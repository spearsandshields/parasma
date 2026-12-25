//! Links on slides: which one a click follows, and which slide it leads to.

use crate::pml::links::{link_at, slide_named};
use crate::pml::PmlRenderer;

use super::{
    build_pptx, calibri_font_cache, CONTENT_TYPES, ROOT_RELS, SLIDE_LAYOUT, SLIDE_LAYOUT_RELS, SLIDE_MASTER, SLIDE_MASTER_RELS,
};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The link at the point (`x`, `y`) of the second of three slides, whose objects are `objects`.
fn at((x, y): (f64, f64), objects: &str) -> Option<String> {
    let rel = |id: &str, kind: &str, target: &str| format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{target}"/>"#);
    let rels = |all: &str| format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#);
    let ids: String = (2..=4).map(|n| format!(r#"<p:sldId id="{}" r:id="rId{n}"/>"#, 254 + n)).collect();
    let names = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
    let deck = format!(
        r#"<p:presentation {names} xmlns:r="{REL}"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#
    );
    // The third slide of the deck is the part `slide1.xml`: the order is that of the list.
    let deck_rels = rel("rId1", "slideMaster", "slideMasters/slideMaster1.xml")
        + &rel("rId2", "slide", "slides/slide3.xml")
        + &rel("rId3", "slide", "slides/slide2.xml")
        + &rel("rId4", "slide", "slides/slide1.xml");
    let slide = |objects: &str| {
        format!(
            r#"<p:sld {names} xmlns:r="{REL}"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{objects}</p:spTree></p:cSld></p:sld>"#
        )
    };
    let layout = rel("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml");
    let links = [("web", "https://a.test/?x=1&amp;y=2"), ("mail", "mailto:a@a.test"), ("script", "javascript:alert(1)")];
    let links: String = links.iter().map(|(id, target)| rel(id, "hyperlink", target)).collect();
    let own = layout.clone() + &links + &rel("last", "slide", "slide1.xml") + &rel("lost", "slide", "slide9.xml");
    let bytes = build_pptx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("ppt/presentation.xml", &deck),
        ("ppt/_rels/presentation.xml.rels", &rels(&deck_rels)),
        ("ppt/slideMasters/slideMaster1.xml", SLIDE_MASTER),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels", SLIDE_MASTER_RELS),
        ("ppt/slideLayouts/slideLayout1.xml", SLIDE_LAYOUT),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels", SLIDE_LAYOUT_RELS),
        ("ppt/slides/slide1.xml", &slide("")),
        ("ppt/slides/_rels/slide1.xml.rels", &rels(&layout)),
        ("ppt/slides/slide2.xml", &slide(objects)),
        ("ppt/slides/_rels/slide2.xml.rels", &rels(&own)),
        ("ppt/slides/slide3.xml", &slide("")),
        ("ppt/slides/_rels/slide3.xml.rels", &rels(&layout)),
    ]);
    let fonts = calibri_font_cache();
    let pages = PmlRenderer::from_pptx(bytes).expect("a deck").build_pages_for_test(&fonts);
    link_at(&pages[1], (x, y), &fonts).map(|link| link.to_string())
}

/// `<a:hlinkClick>` to the relationship `id` with the action `action`.
fn click(id: &str, action: &str) -> String {
    let action = if action.is_empty() { String::new() } else { format!(r#" action="ppaction://{action}""#) };
    format!(r#"<a:hlinkClick r:id="{id}"{action}/>"#)
}

const RED: &str = r#"<a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>"#;

/// A shape of 400 by 100 px in the corner of the slide with a link, a fill and runs of text.
fn shape(click: &str, fill: &str, runs: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="S">{click}</p:cNvPr><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="3810000" cy="952500"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{fill}</p:spPr><p:txBody><a:bodyPr lIns="0" tIns="0" wrap="none"/><a:lstStyle/><a:p>{runs}</a:p></p:txBody></p:sp>"#
    )
}

fn run(click: &str) -> String {
    format!(r#"<a:r><a:rPr sz="1100">{click}</a:rPr><a:t>MMMM</a:t></a:r>"#)
}

const IN_IT: (f64, f64) = (300.0, 60.0);

fn is(link: &str) -> Option<String> {
    Some(link.to_string())
}

#[test]
fn a_shape_opens_its_link_or_goes_to_a_slide() {
    let link = |id: &str, action: &str| at(IN_IT, &shape(&click(id, action), "", ""));
    assert_eq!(link("web", ""), is("url:https://a.test/?x=1&y=2"));
    assert_eq!(link("last", "hlinksldjump"), is("anchor:slide:3"), "by its place in the deck, not by the name of its part");
    assert_eq!(link("", "hlinkshowjump?jump=nextslide"), is("anchor:slide:3"));
    assert_eq!(link("", "hlinkshowjump?jump=previousslide"), is("anchor:slide:1"));
    assert_eq!(link("", "hlinkshowjump?jump=firstslide"), is("anchor:slide:1"));
    assert_eq!(link("", "hlinkshowjump?jump=lastslide"), is("anchor:slide:3"));
    assert_eq!(at((500.0, 60.0), &shape(&click("web", ""), "", "")), None, "beside it");
}

#[test]
fn an_action_that_is_no_jump_is_no_link() {
    for action in ["program", "macro?name=Run", "hlinkfile", "hlinkpres?slideindex=2", "ole?verb=0", "media", "customshow?id=0", "noaction", "hlinkshowjump?jump=endshow", "hlinkshowjump?jump=lastslideviewed"] {
        assert_eq!(at(IN_IT, &shape(&click("web", action), "", "")), None, "{action}");
    }
    assert_eq!(at(IN_IT, &shape(&click("lost", "hlinksldjump"), "", "")), None, "no such slide");
    assert_eq!(at(IN_IT, &shape(&click("none", ""), "", "")), None, "no such relationship");
}

#[test]
fn words_have_their_own_link_and_the_topmost_shape_counts() {
    let web = is("url:https://a.test/?x=1&y=2");
    let mail = is("url:mailto:a@a.test");
    let two = run("") + &run(&click("mail", ""));
    let both = shape(&click("web", ""), RED, &two);
    // Each word is about fifty pixels wide.
    assert_eq!([at((20.0, 8.0), &both), at((70.0, 8.0), &both), at((70.0, 60.0), &both)], [web.clone(), mail.clone(), web.clone()]);
    let plain = shape("", RED, &two);
    assert_eq!([at((20.0, 8.0), &plain), at((70.0, 8.0), &plain)], [None, mail]);
    let covered = shape(&click("web", ""), RED, "") + &shape("", RED, "");
    assert_eq!(at(IN_IT, &covered), None);
    let seen_through = shape(&click("web", ""), RED, "") + &shape("", "", "");
    assert_eq!(at(IN_IT, &seen_through), web);
}

#[test]
fn a_picture_and_a_table_have_links() {
    let picture = r#"<p:pic><p:nvPicPr><p:cNvPr id="4" name="P">CLICK</p:cNvPr><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId9"/></p:blipFill><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="3810000" cy="952500"/></a:xfrm></p:spPr></p:pic>"#;
    let web = is("url:https://a.test/?x=1&y=2");
    assert_eq!(at(IN_IT, &picture.replace("CLICK", &click("web", ""))), web);
    assert_eq!(at(IN_IT, &picture.replace("CLICK", "")), None);
    let cell = |runs: &str| format!(r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p>{runs}</a:p></a:txBody><a:tcPr marL="0" marT="0"/></a:tc>"#);
    let table = format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="5" name="T"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="3810000" cy="952500"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="1905000"/><a:gridCol w="1905000"/></a:tblGrid><a:tr h="952500">{}{}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
        cell(&run("")),
        cell(&run(&click("web", "")))
    );
    assert_eq!([at((20.0, 8.0), &table), at((220.0, 8.0), &table), at((220.0, 60.0), &table)], [None, web, None]);
}

#[test]
fn a_slide_is_named_by_its_number() {
    let named = ["slide:1", "slide:3", "slide:0", "slide:4", "slide:-1", "slide:", "Heading"].map(|name| slide_named(name, 3));
    assert_eq!(named, [Some(0), Some(2), None, None, None, None, None]);
}
