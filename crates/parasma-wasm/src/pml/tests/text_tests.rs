//! What the text of a slide looks like: what it takes from its layout, its master and the
//! presentation, how its lines stand, and what one selects and copies of it.

use super::bullet;
use super::deck_tests::{Parts, MAP, NAMES};
use crate::engine::fonts::FontCache;
use crate::engine::fragment::{Block, FragPara};
use crate::engine::text_body::{BodyParagraph, ParaAlign, VAnchor};
use crate::engine::text_lines::lay;
use crate::engine::units::{emu_to_px, pt_to_px};
use crate::pml::select::{self, PmlSelection, PmlTarget};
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
        self.page().shapes()[0].clone()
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
    let sizes: Vec<f64> = page.shapes().into_iter().map(|shape| shape.paragraphs[0].runs[0].font_pt).collect();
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
    assert!(matches!(shape.room.anchor, VAnchor::Bottom));
    let (x, _, w, _) = shape.room.frame;
    assert_eq!(x - shape.x, emu_to_px(38_100));
    assert!((shape.x + shape.w - x - w - emu_to_px(25_400)).abs() < 1e-9);
}

/// §21.1.2.1.1: columns can be in the layout, and the slide says how far apart they are.
#[test]
fn a_text_has_the_columns_of_its_layout() {
    let layout = text(BODY, &box_at(0), r#"lIns="0" rIns="0" numCol="2""#, "", "<a:p/>");
    let begins = |body: &str| {
        let shape = Texts { layout: &layout, slide: &text(BODY, "", body, "", &HI.repeat(6)), ..Default::default() }.shape();
        let laid = lay(&shape.paragraphs, &shape.room, &FontCache::new());
        laid.paragraphs.iter().map(|p| p.lines[0].pieces[0].x0).collect::<Vec<_>>()
    };
    assert_eq!(begins("")[..], [0.0, 0.0, 0.0, 48.0, 48.0, 48.0]);
    assert_eq!(begins(r#"spcCol="76200""#)[3], 52.0);
    assert_eq!(begins(r#"rtlCol="1""#)[..4], [48.0, 48.0, 48.0, 0.0]);
    assert_eq!(begins(r#"numCol="1""#)[3], 0.0);
}

/// §21.1.2.2.7: a list from right to left, as the master of an Arabic deck has it. It is copied
/// as it was typed, with its direction.
#[test]
fn a_list_from_right_to_left_begins_at_the_right() {
    let master = text(BODY, "", "", &level(1, r#"marL="342900" indent="-342900" algn="r" rtl="1""#, "", ""), "<a:p/>");
    let slide = wide("", "", "", &paragraph(r#"><a:buChar char="•"/>"#, &run("", "אחת שתיים two"))).replace("<p:nvPr>", &format!("<p:nvPr><p:ph {BODY}/>"));
    let page = Texts { master: &master, slide: &slide, ..Default::default() }.page();
    let (shape, fonts) = (page.shapes()[0], FontCache::new());
    let laid = lay(&shape.paragraphs, &shape.room, &fonts);
    let first = laid.boxes(0, &(0..6), &fonts)[0];
    assert!(close(first.0 + first.2, 960.0 - emu_to_px(342_900)), "{first:?}");
    let hit = select::hit_test(&page, 0, first.0 + first.2 - 2.0, first.1 + 5.0, None, &fonts).expect("the first letter");
    assert_eq!((hit.para, hit.byte), (0, 0));
    let all = &copied(&page, &part((0, 0), (0, 21)))[0];
    assert_eq!((all.dir, &all.alignment[..], &all.runs[0].text[..]), ("rtl", "right", "אחת שתיים two"));
}

/// §21.1.2.3.1: Hebrew, Arabic and Thai letters have the face for complex scripts, or one that
/// has them where that has none.
#[test]
fn a_complex_script_has_a_face_of_its_own() {
    let face = |cs: &str, letters: &str, loaded: &[(&str, &str)]| {
        let mut fonts = FontCache::new();
        for (family, file) in loaded {
            let bytes = std::fs::read(format!("{}/test-fonts/{file}-Regular.ttf", env!("CARGO_MANIFEST_DIR"))).expect("a font");
            fonts.insert(family, bytes, 400, false).expect("a font");
        }
        let run = format!(r#"<a:r><a:rPr><a:latin typeface="Carlito"/><a:cs typeface="{cs}"/></a:rPr><a:t>{letters}</a:t></a:r>"#);
        let slide = text("", "", "", "", &format!("<a:p>{run}</a:p>"));
        let pages = Texts { slide: &slide, ..Default::default() }.parts().load().build_pages_for_test(&fonts);
        let run = &pages[0].shapes()[0].paragraphs[0].runs[0];
        run.look(letters.chars().next().expect("a letter")).0.to_string()
    };
    let loaded = [("Carlito", "Carlito"), ("Tinos", "Tinos"), ("Arimo", "Arimo")];
    assert_eq!(face("Tinos", "אחת", &loaded), "Tinos");
    assert_eq!(face("Tinos", "ไทย", &loaded), "Tinos");
    assert_eq!(face("Tinos", "one", &loaded), "Carlito");
    assert_eq!(face("Carlito", "אחת", &loaded), "Arimo", "Carlito has no Hebrew letters");
    assert_eq!(face("Carlito", "אחת", &loaded[..2]), "Carlito", "there is no other");
    // One run can have letters of both scripts.
    let both = [("Tinos", "Tinos"), ("Noto Sans Arabic", "NotoSansArabic")];
    assert_eq!(face("Tinos", "سלام", &both), "Noto Sans Arabic");
    assert_eq!(face("Tinos", "אס", &both), "Tinos");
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
    assert_eq!(dark.pages()[0].shapes()[0].paragraphs[0].runs[0].color, "#ffffff");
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
        let run = &page.tables()[0].cells[0].paragraphs[0].runs[0];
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
    assert_eq!((page.shapes()[0].x, page.shapes()[0].paint.solid_fill_hex()), (emu_to_px(300_000), Some("#aabbcc")));
    assert_eq!((page.pictures()[0].x, page.pictures()[0].w), (emu_to_px(300_000), 96.0));
}

// ─── How its lines stand ────────────────────────────────────────────────────

/// A shape in the corner, 960 px wide and 96 high, without insets. `body` is in its
/// `a:bodyPr`, with its attributes.
fn wide(attrs: &str, body: &str, list: &str, paragraphs: &str) -> String {
    let size = r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="9144000" cy="914400"/></a:xfrm>"#;
    let attrs = format!(r#"lIns="0" tIns="0" rIns="0" bIns="0" {attrs}"#);
    text("", size, &attrs, list, paragraphs).replace(&format!("<a:bodyPr {attrs}/>"), &format!("<a:bodyPr {attrs}>{body}</a:bodyPr>"))
}

/// A run with the attributes `props` of its `a:rPr`.
fn run(props: &str, text: &str) -> String {
    format!("<a:r><a:rPr {props}/><a:t>{text}</a:t></a:r>")
}

fn paragraph(props: &str, runs: &str) -> String {
    format!("<a:p><a:pPr {props}</a:pPr>{runs}</a:p>")
}

fn shape_of(slide: &str) -> SlideShape {
    Texts { slide, ..Default::default() }.shape()
}

/// The top, the height and the baseline of each line, px.
fn lines(shape: &SlideShape) -> Vec<[f64; 3]> {
    let laid = lay(&shape.paragraphs, &shape.room, &FontCache::new());
    laid.paragraphs.iter().flat_map(|p| p.lines.iter().map(|line| [line.top, line.height, line.baseline])).collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// §21.1.2.2.5 and §21.1.2.1.3, with the numbers measured in PowerPoint: a line is 1.2 times as
/// high as its letters are large, by the share that its paragraph has, less what a shrunk text
/// takes off that.
#[test]
fn a_line_is_as_high_as_measured() {
    let height = |share: u32, fit: &str| {
        let spacing = format!(r#"><a:lnSpc><a:spcPct val="{share}"/></a:lnSpc>"#);
        lines(&shape_of(&wide("", fit, "", &paragraph(&spacing, &run(r#"sz="2400""#, "Hi")))))[0][1]
    };
    for (share, points) in [(100_000, 28.8), (90_000, 25.92), (70_000, 20.16), (150_000, 43.2)] {
        assert!(close(height(share, ""), pt_to_px(points)), "{share}");
    }
    let fit = r#"<a:normAutofit fontScale="62500" lnSpcReduction="20000"/>"#;
    assert!(close(height(100_000, fit), pt_to_px(15.0 * 1.2 * 0.8)));
    assert!(close(height(90_000, fit), pt_to_px(15.0 * 1.2 * 0.7)));
    assert!(close(height(90_000, "<a:normAutofit/>"), pt_to_px(25.92)));
}

/// `a:normAutofit@fontScale` (§21.1.2.1.3): shrunk letters have whole points, as measured in
/// PowerPoint. The space before a paragraph does not shrink with them.
#[test]
fn shrunk_letters_have_whole_points() {
    let shrunk = |size: u32, scale: u32| {
        let fit = format!(r#"<a:normAutofit fontScale="{scale}"/>"#);
        let spacing = r#"><a:spcBef><a:spcPts val="1000"/></a:spcBef>"#;
        let p = paragraph(spacing, &run(&format!(r#"sz="{size}""#), "Hi"));
        let shape = shape_of(&wide("", &fit, "", &p.repeat(2)));
        let tops = lines(&shape);
        let pt = shape.paragraphs[0].runs[0].font_pt;
        assert!(close(tops[1][0], pt_to_px(pt * 1.2 + 10.0)), "{tops:?}");
        pt
    };
    assert_eq!([(3600, 92_500), (3400, 90_000), (2500, 90_000), (1600, 90_000), (1300, 90_000)].map(|(size, scale)| shrunk(size, scale)), [33.0, 31.0, 23.0, 14.0, 12.0]);
}

/// §21.1.2.2.1, §21.1.2.2.3: a break makes a line, and a blank paragraph is one, as high as the
/// end of the paragraph says.
#[test]
fn blank_lines_have_their_height() {
    let paragraphs = [
        format!(r#"<a:p>{}<a:br><a:rPr sz="1200"/></a:br>{}</a:p>"#, run(r#"sz="1200""#, "one"), run(r#"sz="1200""#, "two")),
        r#"<a:p><a:endParaRPr sz="4000"/></a:p>"#.to_string(),
        format!("<a:p>{}</a:p>", run(r#"sz="1200""#, "three")),
    ];
    let shape = shape_of(&wide("", "", "", &paragraphs.concat()));
    let heights: Vec<f64> = lines(&shape).iter().map(|line| line[1] / pt_to_px(1.2)).collect();
    assert_eq!(heights.iter().map(|pt| pt.round()).collect::<Vec<_>>(), [12.0, 12.0, 40.0, 12.0]);
    let blank = wide("", "", "", "<a:p/><a:p><a:br/></a:p>");
    assert!(Texts { slide: &blank, ..Default::default() }.page().shapes().is_empty(), "nothing to draw");
}

/// As measured in PowerPoint: one that is held in the middle runs over both ends of its box, and
/// one that is held at the foot over the top.
#[test]
fn a_text_that_is_too_high_runs_over_its_box() {
    let four = format!("<a:p>{}</a:p>", run(r#"sz="2400""#, "Hi")).repeat(4);
    let first = |attrs: &str| lines(&shape_of(&wide(attrs, "", "", &four)))[0][0];
    let over = 4.0 * pt_to_px(28.8) - 96.0;
    assert!(close(first(""), 0.0) && close(first(r#"anchor="ctr""#), -over / 2.0) && close(first(r#"anchor="b""#), -over));
}

/// Insets that leave no height between them hold the text in the middle of where they end, as
/// PowerPoint's own pictures show it.
#[test]
fn insets_that_overlap_leave_their_middle() {
    let middle = |anchor: &str| {
        let attrs = format!(r#"tIns="1219200" bIns="609600" anchor="{anchor}""#);
        let shape = shape_of(&text("", &box_at(0), &attrs, "", HI));
        lines(&shape)[0][0]
    };
    let (at, line) = ((128.0 + 32.0) / 2.0, pt_to_px(18.0 * 1.2));
    assert!(close(middle("t"), at) && close(middle("ctr"), at - line / 2.0) && close(middle("b"), at - line));
}

/// `bodyPr@vert` (§20.1.10.83): the text runs down or up its box, inside the insets that are
/// at its own sides then.
#[test]
fn a_text_on_its_end_turns_in_its_box() {
    let place = |vert: &str| {
        let attrs = format!(r#"vert="{vert}" lIns="12700" tIns="25400" rIns="38100" bIns="50800""#);
        let shape = shape_of(&text("", r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="9144000" cy="914400"/></a:xfrm>"#, &attrs, "", HI));
        let (x, y, w, h) = shape.room.frame;
        let corners = [(x, y), (x + w, y + h)].map(|(x, y)| shape.text_transform.apply(x, y));
        corners.map(|(x, y)| (x.round(), y.round()))
    };
    let pt = |pt: f64| pt_to_px(pt).round();
    assert_eq!(place("horz"), [(pt(1.0), pt(2.0)), (960.0 - pt(3.0), 96.0 - pt(4.0))]);
    assert_eq!(place("vert"), [(960.0 - pt(3.0), pt(2.0)), (pt(1.0), 96.0 - pt(4.0))]);
    assert_eq!(place("vert270"), [(pt(1.0), 96.0 - pt(4.0)), (960.0 - pt(3.0), pt(2.0))]);
}

/// The letters of a vertical title stand below each other, and a click finds them there.
#[test]
fn an_east_asian_title_goes_down() {
    let page = Texts { slide: &wide(r#"vert="eaVert""#, "", "", &paragraph("><a:buNone/>", &run(r#"sz="2400""#, "文字"))), ..Default::default() }.page();
    let fonts = FontCache::new();
    let boxes: Vec<_> = [part((0, 0), (0, 3)), part((0, 3), (0, 6))].iter().map(|letter| select::selection_rects(&page, letter, &fonts).remove(0)).collect();
    let em = pt_to_px(24.0);
    for (n, b) in boxes.iter().enumerate() {
        assert!(close(b.y, n as f64 * em) && close(b.h, em) && close(b.x + b.w, 960.0) && close(b.w, 1.2 * em), "{n}: {} {} {} {}", b.x, b.y, b.w, b.h);
        let hit = select::hit_test(&page, 0, b.x + 5.0, b.y + 5.0, None, &fonts).expect("a letter");
        assert_eq!(hit.byte, 3 * n);
    }
}

// ─── Bullets ────────────────────────────────────────────────────────────────

/// §21.1.2.4: a bullet looks like the first letters of its paragraph, but for the face, the
/// colour and the size that it has of its own, from the paragraph or from the lists over it.
#[test]
fn a_bullet_has_a_look_of_its_own() {
    let list = r#"<a:lvl1pPr marL="342900" indent="-342900"><a:buClr><a:srgbClr val="FF0000"/></a:buClr><a:buSzPct val="50000"/><a:buFont typeface="Wingdings"/><a:buChar char="&#167;"/></a:lvl1pPr>"#;
    let look = |own: &str| {
        let shape = shape_of(&wide("", "", list, &paragraph(&format!(">{own}"), &run(r#"sz="2000" b="1" u="sng" spc="300""#, "Hi"))));
        let bullet = shape.paragraphs[0].bullet.as_ref().expect("a bullet").run.clone();
        assert_eq!((bullet.lines_under, bullet.spacing, bullet.bold), (0, 0.0, true));
        (bullet.shown(), bullet.font_pt, bullet.color)
    };
    let of = |text: &str, size: f64, color: &str| (text.to_string(), size, color.to_string());
    assert_eq!(look(""), of("\u{25aa}", 10.0, "#ff0000"));
    assert_eq!(look("<a:buClrTx/><a:buSzTx/>"), of("\u{25aa}", 20.0, "#000000"));
    assert_eq!(look(r#"<a:buFontTx/><a:buChar char="-"/>"#), of("-", 10.0, "#ff0000"));
    assert_eq!(look(r#"<a:buSzPts val="1600"/><a:buFont typeface="Arial"/><a:buChar char="o"/>"#), of("o", 16.0, "#ff0000"));
    let long = format!(r#"<a:buFontTx/><a:buChar char="{}"/>"#, "é".repeat(100_000));
    assert_eq!(look(&long).0, "é".repeat(16));
    // One before a link has the colour of the text.
    let link = r#"<a:r><a:rPr><a:hlinkClick r:id="none"/></a:rPr><a:t>Hi</a:t></a:r>"#;
    let linked = shape_of(&wide("", "", "", &paragraph(r#"><a:buChar char="-"/>"#, link)));
    assert_eq!(linked.paragraphs[0].bullet.as_ref().map(|bullet| bullet.run.color.as_str()), Some("#000000"));
    // A blank paragraph has none.
    let blank = shape_of(&wide("", "", list, &format!("<a:p/>{HI}")));
    assert_eq!(blank.paragraphs.iter().map(|p| p.bullet.is_some()).collect::<Vec<_>>(), [false, true]);
}

/// §21.1.2.4.1: a list goes on over blank paragraphs and over deeper levels, and begins anew
/// after one that is in no list, in another one or further out.
#[test]
fn numbers_go_on_as_long_as_their_list_does() {
    let item = |level: usize, bullet: &str| paragraph(&format!(r#"lvl="{level}">{bullet}"#), &run("", "x"));
    let number = |scheme: &str| format!(r#"<a:buAutoNum type="{scheme}"/>"#);
    let (first, letter) = (number("arabicPeriod"), number("alphaLcParenR"));
    let dot = r#"<a:buChar char="-"/>"#;
    let numbers = |items: &[String]| {
        let shape = shape_of(&wide("", "", "", &items.concat()));
        shape.paragraphs.iter().map(|p| bullet(p).unwrap_or("").to_string()).collect::<Vec<_>>()
    };
    let blank = "<a:p/>".to_string();
    assert_eq!(numbers(&[item(0, &first), blank, item(1, dot), item(0, &first)]), ["1.", "", "-", "2."]);
    assert_eq!(numbers(&[item(0, &first), item(0, ""), item(0, &first)]), ["1.", "", "1."]);
    assert_eq!(numbers(&[item(1, &letter), item(1, &letter), item(0, &first), item(1, &letter)]), ["a)", "b)", "1.", "a)"]);
    assert_eq!(numbers(&[item(0, &first), item(0, &letter), item(0, r#"<a:buAutoNum type="alphaLcParenR" startAt="4"/>"#)]), ["1.", "a)", "d)"]);
}

// ─── Letters ────────────────────────────────────────────────────────────────

/// §21.1.2.2.4: the number of a slide is that of its place, by the first one of the
/// presentation (`p:presentation@firstSlideNum`, §19.2.1.26). Another field has the text that
/// was saved.
#[test]
fn a_field_shows_the_number_of_its_slide() {
    let field = |kind: &str| format!(r#"<a:p><a:fld id="{{0}}" type="{kind}"><a:rPr/><a:t>saved</a:t></a:fld></a:p>"#);
    let slide = wide("", "", "", &[field("slidenum"), field("datetime1")].concat());
    let numbers = |attrs: &str| {
        let ids: String = (1..=2).map(|n| format!(r#"<p:sldId id="{}" r:id="s{n}"/>"#, 255 + n)).collect();
        let xml = format!(r#"<p:presentation {NAMES} {attrs}><p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#);
        let rels = [("s1", "slide", "slides/slide1.xml"), ("s2", "slide", "slides/slide2.xml")];
        let deck = Parts::default().part("", "", &[("rId1", "officeDocument", "ppt/presentation.xml")]).part("ppt/presentation.xml", &xml, &rels);
        let deck = deck.master(1, "112233", MAP, "").slide("slide1", 1, &slide).slide("slide2", 1, &slide);
        deck.pages().iter().map(|page| page.shapes()[0].paragraphs.iter().map(|p| p.text()).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>()
    };
    assert_eq!(numbers(""), ["1 saved", "2 saved"]);
    assert_eq!(numbers(r#"firstSlideNum="0""#), ["0 saved", "1 saved"]);
    assert_eq!(numbers(r#"firstSlideNum="-3""#), ["-3 saved", "-2 saved"]);
}

/// §21.1.2.3.9: the lines at the letters, how far they stand apart and above the line.
#[test]
fn a_run_reads_as_its_properties_say() {
    let read = |props: &str| shape_of(&wide("", "", "", &format!("<a:p>{}</a:p>", run(props, "Hi")))).paragraphs.remove(0).runs.remove(0);
    let marks = |props: &str| (read(props).lines_under, read(props).lines_through);
    assert_eq!(marks(r#"u="sng" strike="sngStrike""#), (1, 1));
    assert_eq!(marks(r#"u="dbl" strike="dblStrike""#), (2, 2));
    assert_eq!(marks(r#"u="none" strike="noStrike""#), (0, 0));
    assert!(close(read(r#"spc="-150""#).spacing, pt_to_px(-1.5)));
    let raised = read(r#"sz="1800" baseline="30000""#);
    assert!(close(raised.rise, pt_to_px(5.4)) && close(raised.font_pt, 12.0) && raised.line_pt == 18.0);
    assert!(read(r#"baseline="-25000""#).rise < 0.0);
    assert_eq!(read(r#"cap="all""#).shown(), "HI");
}

/// A sign from a symbol font is a letter of that font by its number (§21.1.2.3.10).
#[test]
fn a_sign_of_a_symbol_font_shows_as_that_sign() {
    let shown = |faces: &str, text: &str| {
        let run = format!("<a:p><a:r><a:rPr>{faces}</a:rPr><a:t>{text}</a:t></a:r></a:p>");
        shape_of(&wide("", "", "", &run)).paragraphs[0].runs[0].shown()
    };
    let (sym, latin) = (r#"<a:sym typeface="Wingdings"/>"#, r#"<a:latin typeface="Wingdings"/>"#);
    let arrow = shown(latin, "\u{e0}");
    assert_ne!(arrow, "\u{e0}");
    assert_eq!(shown(sym, "\u{e0} "), format!("{arrow} "));
    assert_eq!(shown(sym, "\u{f0e0}"), arrow);
    assert_eq!(shown(sym, "voil\u{e0}"), "voil\u{e0}", "a text that follows a sign");
    assert_eq!(shown("", "\u{e0}"), "\u{e0}");
}

// ─── What one selects and copies ────────────────────────────────────────────

/// A numbered list with all that a text can have, shrunk and turned.
fn list_of_all() -> SlidePage {
    let link = r#"<a:r><a:rPr><a:hlinkClick r:id="web"/></a:rPr><a:t>link</a:t></a:r>"#;
    let props = r#"marL="342900" indent="-342900"><a:buAutoNum type="romanUcPeriod"/>"#;
    let first = [
        run(r#"cap="all" u="sng""#, "Straße"),
        "<a:br/>".into(),
        run(r#"strike="dblStrike""#, "a\tb "),
        r#"<a:fld id="{0}" type="slidenum"><a:t>9</a:t></a:fld>"#.into(),
        run(r#"baseline="30000""#, "th"),
        link.into(),
    ];
    let paragraphs = [paragraph(props, &first.concat()), "<a:p/>".into(), paragraph(props, &run("", "last words"))].concat();
    let slide = wide("", r#"<a:normAutofit fontScale="70000" lnSpcReduction="10000"/>"#, "", &paragraphs).replace(r#"<a:xfrm>"#, r#"<a:xfrm rot="1800000">"#);
    Texts { slide: &slide, rels: &[("web", "hyperlink", "https://example.com/")], ..Default::default() }.page()
}

fn part(from: (usize, usize), to: (usize, usize)) -> PmlSelection {
    PmlSelection { slide: 0, target: PmlTarget::Shape(0), start_para: from.0, start_byte: from.1, end_para: to.0, end_byte: to.1 }
}

fn copied(page: &SlidePage, part: &PmlSelection) -> Vec<FragPara> {
    let blocks = select::extract_range(page, part).blocks.into_iter();
    blocks.map(|block| if let Block::Para(p) = block { p } else { panic!("no paragraph") }).collect()
}

/// What is copied is what was typed, with its look, and the breaks and blank paragraphs in it.
#[test]
fn a_copy_has_what_was_typed() {
    let page = list_of_all();
    let all = copied(&page, &part((0, 0), (2, 99)));
    let texts: Vec<String> = all.iter().map(|p| p.runs.iter().map(|run| run.text.as_str()).collect()).collect();
    assert_eq!(texts, ["Straße\na\tb 1thlink", "", "last words"]);

    let runs = &all[0].runs;
    assert_eq!((runs[0].underline, runs[2].double_strike, runs[4].vert_align), ("single", true, "superscript"));
    assert_eq!((runs[4].font_size_pt, runs[5].underline), (runs[0].font_size_pt, "single"));
    assert!(runs[5].link.is_some());
    let markers: Vec<_> = all.iter().map(|p| p.list.as_ref().map(|list| (list.marker.as_str(), list.value, list.fmt.as_str()))).collect();
    assert_eq!(markers, [Some(("I.", 1, "upperRoman")), None, Some(("II.", 2, "upperRoman"))]);

    // A part of a paragraph is no item of a list.
    let some = copied(&page, &part((0, 8), (2, 0)));
    assert_eq!(some[0].runs.iter().map(|run| run.text.as_str()).collect::<String>(), "a\tb 1thlink");
    assert!(some.iter().all(|p| p.list.is_none()));
}

/// §21.1.2.3.4: the colour behind the letters goes with them into a copy.
#[test]
fn marked_letters_are_copied_with_their_mark() {
    let marked = r#"<a:r><a:rPr><a:highlight><a:srgbClr val="FFFF00"/></a:highlight></a:rPr><a:t>marked</a:t></a:r>"#;
    let slide = wide("", "", "", &paragraph(">", &(run("", "plain ") + marked)));
    let page = Texts { slide: &slide, ..Default::default() }.page();
    let marks: Vec<_> = copied(&page, &part((0, 0), (0, 99))).remove(0).runs.into_iter().map(|run| run.run_shading).collect();
    assert_eq!(marks, [None, Some("#ffff00".to_string())]);
}

/// The box of each letter is where a click finds that letter, whatever is drawn for it, on a
/// text that is turned and shrunk.
#[test]
fn a_click_finds_the_letter_that_is_there() {
    let (page, fonts) = (list_of_all(), FontCache::new());
    let turn = page.shapes()[0].text_transform;
    let mut seen = 0;
    for (n, p) in page.shapes()[0].paragraphs.iter().enumerate() {
        for (at, c) in p.text().char_indices() {
            let letter = part((n, at), (n, at + c.len_utf8()));
            let laid = lay(&page.shapes()[0].paragraphs, &page.shapes()[0].room, &fonts);
            let Some(&(x, y, w, h)) = laid.boxes(n, &(at..letter.end_byte), &fonts).first() else { continue };
            let (x, y) = turn.apply(x + w * 0.2, y + h / 2.0);
            let hit = select::hit_test(&page, 0, x, y, None, &fonts).expect("a letter");
            assert_eq!((hit.target, hit.para, hit.byte), (PmlTarget::Shape(0), n, at), "{c:?}");
            assert_eq!(select::selection_rects(&page, &letter, &fonts).len(), 1);
            let link = crate::pml::links::link_at(&page, (x, y), &fonts);
            assert_eq!(link.is_some(), n == 0 && at >= p.text().len() - "link".len(), "{c:?}");
            seen += 1;
        }
    }
    assert_eq!(seen, "Straßea\tb 1thlink".chars().count() + "last words".chars().count());
}

/// A text that runs over its box is there for a click, and paints on a part of the page that
/// has only this of it.
#[test]
fn a_text_outside_its_box_is_there() {
    let five = format!("<a:p>{}</a:p>", run(r#"sz="2400""#, "Hi")).repeat(5);
    let page = Texts { slide: &wide("", "", "", &five), ..Default::default() }.page();
    let fonts = FontCache::new();
    let hit = select::hit_test(&page, 0, 1.0, 180.0, None, &fonts).expect("the last line");
    assert_eq!((hit.para, hit.byte), (4, 0));
    assert!(select::hit_test(&page, 0, 500.0, 180.0, None, &fonts).is_none(), "beside it");
    assert!(page.shapes()[0].covers.3 > 190.0);
}
