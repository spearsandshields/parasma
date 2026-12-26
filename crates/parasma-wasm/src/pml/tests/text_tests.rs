//! What the text of a slide looks like: what it takes from its layout, its master and the
//! presentation.

use super::deck_tests::{Parts, MAP, NAMES};
use crate::engine::units::emu_to_px;
use crate::engine::text_body::{BodyParagraph, ParaAlign, VAnchor};
use crate::pml::shape::{SlidePage, SlideShape};

/// A deck of one slide, by what each of its parts has in it.
#[derive(Default, Clone)]
struct Texts<'a> {
    /// `p:defaultTextStyle` of the presentation.
    default: &'a str,
    /// The objects of the master, and what is in its `p:txStyles`.
    master: &'a str,
    styles: &'a str,
    layout: &'a str,
    slide: &'a str,
    /// Where the relationships of the slide lead, but for its layout.
    rels: &'a [(&'a str, &'a str, &'a str)],
}

impl Texts<'_> {
    fn parts(&self) -> Parts {
        let tree = |objects: &str| format!("<p:cSld><p:spTree>{objects}</p:spTree></p:cSld>");
        let presentation = format!(
            r#"<p:presentation {NAMES}><p:sldIdLst><p:sldId id="256" r:id="s"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/><p:defaultTextStyle>{}</p:defaultTextStyle></p:presentation>"#,
            self.default
        );
        let master = format!(r#"<p:sldMaster {NAMES}>{}<p:clrMap {MAP} hlink="hlink"/><p:txStyles>{}</p:txStyles></p:sldMaster>"#, tree(self.master), self.styles);
        Parts::default()
            .part("", "", &[("rId1", "officeDocument", "ppt/presentation.xml")])
            .part("ppt/presentation.xml", &presentation, &[("s", "slide", "slides/slide1.xml")])
            .part("ppt/theme/theme1.xml", super::THEME1, &[])
            .part("ppt/slideMasters/slideMaster1.xml", &master, &[("t", "theme", "../theme/theme1.xml")])
            .part("ppt/slideLayouts/slideLayout1.xml", &format!("<p:sldLayout {NAMES}>{}</p:sldLayout>", tree(self.layout)), &[("m", "slideMaster", "../slideMasters/slideMaster1.xml")])
            .part("ppt/slides/slide1.xml", &format!("<p:sld {NAMES}>{}</p:sld>", tree(self.slide)), &[&[("l", "slideLayout", "../slideLayouts/slideLayout1.xml")], self.rels].concat())
    }

    fn page(&self) -> SlidePage {
        self.parts().pages().remove(0)
    }

    /// The first shape of the slide.
    fn shape(&self) -> SlideShape {
        self.page().shapes.remove(0)
    }

    /// Its first paragraph.
    fn paragraph(&self) -> BodyParagraph {
        self.shape().paragraphs.remove(0)
    }
}

/// The attributes of a `p:ph` that a layout and a master have for the text of a slide.
const BODY: &str = r#"type="body" idx="1""#;

/// A shape: the placeholder `ph` (none if it is empty), its properties, the attributes of its
/// `a:bodyPr`, what is in its `a:lstStyle`, and its paragraphs.
fn text(ph: &str, props: &str, body: &str, list: &str, paragraphs: &str) -> String {
    let ph = if ph.is_empty() { String::new() } else { format!("<p:ph {ph}/>") };
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="S"/><p:cNvSpPr/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr>{props}</p:spPr><p:txBody><a:bodyPr {body}/><a:lstStyle>{list}</a:lstStyle>{paragraphs}</p:txBody></p:sp>"#
    )
}

/// A placeholder whose list style says `size`, hundredths of a point, for the first level.
fn sized(ph: &str, size: u32) -> String {
    text(ph, "", "", &level(1, "", &format!(r#"sz="{size}""#), ""), "<a:p/>")
}

fn level(n: usize, attrs: &str, run: &str, inside: &str) -> String {
    format!(r#"<a:lvl{n}pPr {attrs}><a:defRPr {run}>{inside}</a:defRPr></a:lvl{n}pPr>"#)
}

fn box_at(x: i64) -> String {
    format!(r#"<a:xfrm><a:off x="{x}" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm>"#)
}

fn color(hex: &str) -> String {
    format!(r#"<a:solidFill><a:srgbClr val="{hex}"/></a:solidFill>"#)
}

const HI: &str = "<a:p><a:r><a:t>Hi</a:t></a:r></a:p>";

// ─── What a text inherits ───────────────────────────────────────────────────

/// §21.1.2.4.12, §19.3.1.52 and §19.2.1.8: each says what those before it leave open, in this
/// order: the run, the list style of the shape, that of the layout, that of the master, the
/// style of the master for the kind of text, and that of the presentation.
#[test]
fn a_run_takes_what_it_leaves_open_from_the_nearest_that_says_it() {
    let all = |size: u32| level(1, "", &format!(r#"sz="{size}""#), "");
    let (master, layout) = (sized(BODY, 1300), sized(BODY, 1200));
    let styles = format!("<p:bodyStyle>{}</p:bodyStyle><p:otherStyle>{}</p:otherStyle><p:titleStyle>{}</p:titleStyle>", all(1400), all(4100), all(4200));
    let own = r#"<a:p><a:r><a:rPr sz="1000"/><a:t>Hi</a:t></a:r></a:p>"#;
    let slides = [(all(1100), own), (all(1100), HI), (String::new(), HI)].map(|(list, p)| text(BODY, "", "", &list, p));
    let default = all(1500);
    let mut deck = Texts { default: &default, master: &master, styles: &styles, layout: &layout, slide: &slides[0], rels: &[] };
    let mut sizes = vec![deck.paragraph().runs[0].font_pt];
    for slide in &slides[1..] {
        deck.slide = slide;
        sizes.push(deck.paragraph().runs[0].font_pt);
    }
    deck.layout = "";
    sizes.push(deck.paragraph().runs[0].font_pt);
    deck.master = "";
    sizes.push(deck.paragraph().runs[0].font_pt);
    deck.styles = "";
    sizes.push(deck.paragraph().runs[0].font_pt);
    deck.default = "";
    sizes.push(deck.paragraph().runs[0].font_pt);
    assert_eq!(sizes, [10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 18.0]);
}

/// §21.1.2.4.13 and those after it: a paragraph takes from the level that it has, and what
/// that leaves open from `a:defPPr` of the same list.
#[test]
fn a_paragraph_takes_from_its_own_level() {
    let styles = format!(
        r#"<p:bodyStyle><a:defPPr algn="r"><a:defRPr sz="900" i="1"/></a:defPPr>{}{}</p:bodyStyle>"#,
        level(1, r#"algn="ctr""#, r#"sz="2000""#, ""),
        level(3, r#"marL="914400" indent="-457200""#, r#"b="1""#, "")
    );
    let slide = text(BODY, "", "", "", &format!(r#"{HI}<a:p><a:pPr lvl="2"/><a:r><a:t>Hi</a:t></a:r></a:p>"#));
    let shape = Texts { styles: &styles, slide: &slide, ..Default::default() }.shape();
    let [first, third] = &shape.paragraphs[..] else { panic!("two paragraphs") };
    assert_eq!((first.align, first.indent_rest_px, first.runs[0].font_pt, first.runs[0].bold, first.runs[0].italic), (ParaAlign::Center, 0.0, 20.0, false, true));
    assert_eq!((third.align, third.indent_first_px, third.indent_rest_px), (ParaAlign::Right, emu_to_px(457_200), emu_to_px(914_400)));
    assert_eq!((third.runs[0].font_pt, third.runs[0].bold, third.runs[0].italic), (9.0, true, true));
}

/// Titles, texts and the rest each have a style in the master (§19.3.1.49, .5 and .35), and a
/// text box has that of the presentation.
#[test]
fn each_kind_of_text_has_its_own_style() {
    let all = |size: u32| level(1, "", &format!(r#"sz="{size}""#), "");
    let styles = format!("<p:titleStyle>{}</p:titleStyle><p:bodyStyle>{}</p:bodyStyle><p:otherStyle>{}</p:otherStyle>", all(4000), all(2000), all(1000));
    let default = all(1600);
    let kinds = [r#"type="ctrTitle""#, r#"type="title""#, BODY, r#"type="subTitle" idx="1""#, r#"idx="7""#, r#"type="ftr" idx="11""#, r#"type="sldNum" idx="12""#, ""];
    let slide: String = kinds.iter().map(|ph| text(ph, "", "", "", HI)).collect();
    let page = Texts { default: &default, styles: &styles, slide: &slide, ..Default::default() }.page();
    let sizes: Vec<f64> = page.shapes.iter().map(|shape| shape.paragraphs[0].runs[0].font_pt).collect();
    assert_eq!(sizes, [40.0, 40.0, 20.0, 20.0, 20.0, 10.0, 10.0, 16.0]);
}

/// §19.3.1.36: of two texts in a layout each slide has the one with its `@idx`. Where the slide
/// has another, it is the first of the kind, and a `subTitle` finds the body of the master.
#[test]
fn a_placeholder_stands_for_the_one_with_its_number() {
    let placed = |ph: &str, x: i64| text(ph, &box_at(x), "", "", "<a:p/>");
    let layout = [placed(r#"type="body" idx="1""#, 100_000), placed(r#"type="body" idx="2""#, 200_000), placed(r#"type="pic" idx="3""#, 300_000)].concat();
    let master = [placed(r#"type="title""#, 400_000), placed(BODY, 500_000)].concat();
    let at = |ph: &str| Texts { master: &master, layout: &layout, slide: &text(ph, "", "", "", HI), ..Default::default() }.shape().x;
    assert_eq!(at(r#"type="body" idx="2""#), emu_to_px(200_000));
    assert_eq!(at(r#"idx="2""#), emu_to_px(200_000), "one without a kind");
    assert_eq!(at(r#"type="body" idx="9""#), emu_to_px(100_000));
    assert_eq!(at(r#"type="subTitle" idx="9""#), emu_to_px(500_000));
    assert_eq!(at(r#"type="ctrTitle" idx="1""#), emu_to_px(400_000), "a title is no text, whatever its number");
}

/// §21.1.2.1.1: each property of the body for itself, one from the layout beside one from the
/// master.
#[test]
fn a_text_stands_as_its_layout_and_its_master_say() {
    let master = text(BODY, "", r#"anchor="b" lIns="12700" rIns="25400""#, "", "<a:p/>");
    let layout = text(BODY, "", r#"lIns="38100""#, "", "<a:p/>");
    let shape = Texts { master: &master, layout: &layout, slide: &text(BODY, "", "", "", HI), ..Default::default() }.shape();
    assert!(matches!(shape.anchor, VAnchor::Bottom));
    assert_eq!((shape.insets.left, shape.insets.right), (emu_to_px(38_100), emu_to_px(25_400)));
}

/// §20.1.4.1.17: the style of a shape names a font and a colour for its text. They go over the
/// style of the presentation and under its own list style.
#[test]
fn a_shape_has_the_font_and_the_colour_of_its_style() {
    let default = level(1, "", r#"sz="1600""#, &format!(r#"{}<a:latin typeface="Courier New"/>"#, color("101010")));
    let style = |list: &str| {
        text("", &box_at(0), "", list, HI).replace("<p:txBody>", r#"<p:style><a:lnRef idx="0"><a:schemeClr val="accent1"/></a:lnRef><a:fillRef idx="0"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"><a:schemeClr val="accent1"/></a:effectRef><a:fontRef idx="major"><a:srgbClr val="ABCDEF"/></a:fontRef></p:style><p:txBody>"#)
    };
    let deck = |slide: &str| {
        let deck = Texts { default: &default, slide, ..Default::default() };
        let run = deck.paragraph().runs.remove(0);
        (run.color, run.font_pt, deck.parts().load().font_families().contains(&"Courier New".to_string()))
    };
    assert_eq!(deck(&style("")), ("#abcdef".to_string(), 16.0, false));
    assert_eq!(deck(&text("", &box_at(0), "", "", HI)), ("#101010".to_string(), 16.0, true));
    assert_eq!(deck(&style(&level(1, "", "", &color("123456")))), ("#123456".to_string(), 16.0, false));
}

/// Where nothing names a colour a text has `tx1` of its theme, by the colour mapping.
#[test]
fn a_text_without_a_colour_has_that_of_the_theme() {
    let slide = text("", &box_at(0), "", "", HI);
    assert_eq!(Texts { slide: &slide, ..Default::default() }.paragraph().runs[0].color, "#000000");
    let dark = Parts::default().presentation(&["slide1"], &["slide1"]).master(1, "112233", super::deck_tests::DARK, "").slide("slide1", 1, &slide);
    assert_eq!(dark.pages()[0].shapes[0].paragraphs[0].runs[0].color, "#ffffff");
}

/// §21.1.2.3.5: a link has the colour of the theme for links, whatever its run says, unless it
/// says that it keeps its own.
#[test]
fn a_link_has_the_colour_of_links() {
    let link = |inside: &str| {
        let run = format!(r#"<a:p><a:r><a:rPr>{}<a:hlinkClick r:id="none">{inside}</a:hlinkClick></a:rPr><a:t>Hi</a:t></a:r></a:p>"#, color("123456"));
        Texts { slide: &text("", &box_at(0), "", "", &run), ..Default::default() }.paragraph().runs.remove(0).color
    };
    assert_eq!(link(""), "#0563c1");
    let keeps = r#"<a:extLst><a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}"><ahyp:hlinkClr xmlns:ahyp="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/></a:ext></a:extLst>"#;
    assert_eq!(link(keeps), "#123456");
}

/// The text of a cell has the style of the presentation, and its own list style over it.
#[test]
fn a_cell_takes_from_the_presentation() {
    let default = level(1, "", r#"sz="1400""#, &color("445566"));
    let table = |list: &str| {
        format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" name="T"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="914400"/></a:tblGrid><a:tr h="914400"><a:tc><a:txBody><a:bodyPr/><a:lstStyle>{list}</a:lstStyle>{HI}</a:txBody><a:tcPr/></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#
        )
    };
    let run = |list: &str| {
        let page = Texts { default: &default, slide: &table(list), ..Default::default() }.page();
        let run = &page.tables[0].cells[0].paragraphs[0].runs[0];
        (run.font_pt, run.color.clone())
    };
    assert_eq!(run(""), (14.0, "#445566".to_string()));
    assert_eq!(run(&level(1, "", r#"sz="1100""#, "")), (11.0, "#445566".to_string()));
}

/// A placeholder has the outline and the fill of its layout, too, and a picture in one its
/// place.
#[test]
fn a_placeholder_looks_as_its_layout_says() {
    let look = format!(r#"{}<a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>{}"#, box_at(300_000), color("AABBCC"));
    let layout = text(r#"type="pic" idx="13""#, &look, "", "", "<a:p/>");
    let picture = r#"<p:pic><p:nvPicPr><p:cNvPr id="4" name="P"/><p:cNvPicPr/><p:nvPr><p:ph type="pic" idx="13"/></p:nvPr></p:nvPicPr><p:blipFill><a:blip r:embed="p"/></p:blipFill><p:spPr/></p:pic>"#;
    let slide = [text(r#"type="pic" idx="13""#, "", "", "", HI), picture.to_string()].concat();
    let page = Texts { layout: &layout, slide: &slide, rels: &[("p", "image", "../media/image1.png")], ..Default::default() }.page();
    assert_eq!((page.shapes[0].x, page.shapes[0].paint.solid_fill_hex()), (emu_to_px(300_000), Some("#aabbcc")));
    assert_eq!((page.pictures[0].x, page.pictures[0].w), (emu_to_px(300_000), 96.0));
}
