//! A small document must stay small: a number it gives makes no more than a page
//! can show, and what it names many times is kept once.
//!
//! The cases are small on purpose, so that what they guard against shows in a
//! test, and even then takes less than 100 MB.

use std::rc::Rc;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::oracle_tests::{build_docx, load_test_fonts};
use crate::{LoadedDoc, Viewer};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A document of `body`, with `parts`, each a kind of relationship and the
/// inside of its root element.
fn docx(body: &str, parts: &[(&str, &str)]) -> Vec<u8> {
    const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
    let rels = |inner: &str| format!(r#"<Relationships xmlns="{PACKAGE}/relationships">{inner}</Relationships>"#);
    let word = |root: &str, inner: &str| format!(r#"<w:{root} xmlns:w="{W}" xmlns:r="{R}">{inner}</w:{root}>"#);
    let mut files = vec![
        ("[Content_Types].xml".to_string(), format!(r#"<Types xmlns="{PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#)),
        ("_rels/.rels".to_string(), rels(&format!(r#"<Relationship Id="rId1" Type="{R}/officeDocument" Target="word/document.xml"/>"#))),
        ("word/document.xml".to_string(), word("document", &format!("<w:body>{body}</w:body>"))),
    ];
    let mut named = String::new();
    for (kind, inner) in parts {
        named += &format!(r#"<Relationship Id="{kind}" Type="{R}/{kind}" Target="{kind}.xml"/>"#);
        files.push((format!("word/{kind}.xml"), word(kind, inner)));
    }
    files.push(("word/_rels/document.xml.rels".to_string(), rels(&named)));
    let files: Vec<(&str, &String)> = files.iter().map(|(name, text)| (name.as_str(), text)).collect();
    build_docx(&files.iter().map(|(name, text)| (*name, text.as_bytes())).collect::<Vec<_>>())
}

fn open(body: &str, parts: &[(&str, &str)]) -> Viewer {
    let mut viewer = Viewer::new().expect("Viewer::new");
    load_test_fonts(&mut viewer);
    viewer.load_docx(docx(body, parts)).expect("load_docx");
    viewer
}

/// What the first page draws.
fn first_page(viewer: &Viewer) -> Vec<DrawCmd> {
    viewer.run_layout_native().expect("layout");
    let painter = RecordingPainter::new();
    viewer.paint_wml_page(0, &painter, None).expect("paint");
    painter.take()
}

#[test]
fn a_line_far_past_the_page_is_not_drawn_there() {
    // Two million twips are 133,333 px.
    let page = first_page(&open(
        r#"<w:p><w:pPr><w:pBdr><w:top w:val="wave" w:sz="4" w:space="1" w:color="auto"/></w:pBdr>
             <w:tabs><w:tab w:val="left" w:leader="dot" w:pos="2000000"/></w:tabs><w:ind w:right="-2000000"/></w:pPr>
           <w:r><w:rPr><w:u w:val="wavyDouble"/></w:rPr><w:tab/><w:t>x</w:t></w:r></w:p>"#,
        &[],
    ));
    let curves = page.iter().filter(|c| matches!(c, DrawCmd::QuadraticCurveTo { .. })).count();
    assert!((3_000..30_000).contains(&curves), "the border and both rules, near the page: {curves}");
    let longest = page.iter().filter_map(|c| match c {
        DrawCmd::FillText { text, .. } => Some(text.len()),
        _ => None,
    });
    assert!((1_000..8_449).contains(&longest.max().unwrap()), "the leader");
}

#[test]
fn a_paragraph_reads_so_many_tab_stops() {
    let bars: String = (1..=5_000).map(|i| format!(r#"<w:tab w:val="bar" w:pos="{i}"/>"#)).collect();
    let page = first_page(&open(&format!("<w:p><w:pPr><w:tabs>{bars}</w:tabs></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"), &[]));
    let lines = page.iter().filter(|c| matches!(c, DrawCmd::LineTo { .. } | DrawCmd::FillRect { .. })).count();
    assert!((256..300).contains(&lines), "{lines}");
}

#[test]
fn the_instances_of_a_list_share_its_levels() {
    let level = |i: i64| format!(r#"<w:lvl w:ilvl="{i}"><w:lvlText w:val="{}"/><w:pPr><w:ind w:left="1"/></w:pPr><w:rPr><w:rFonts w:ascii="Arimo"/></w:rPr></w:lvl>"#, "x".repeat(10_000));
    let nums: String = (1..=100).map(|i| format!(r#"<w:num w:numId="{i}"><w:abstractNumId w:val="0"/></w:num>"#)).collect();
    let levels: String = [0, 8, 9, 3_000_000].map(level).concat();
    let viewer = open("<w:p/>", &[("numbering", &format!(r#"<w:abstractNum w:abstractNumId="0">{levels}</w:abstractNum>{nums}"#))]);
    let LoadedDoc::Wml(doc) = &viewer.loaded else { panic!("a document") };
    let levels = &doc.numbering_levels;
    assert_eq!(levels.len(), 200, "the levels that a list has");
    let (one, other) = (&levels[&(1, 8)], &levels[&(100, 8)]);
    assert!(Rc::ptr_eq(&one.lvl_text, &other.lvl_text) && Rc::ptr_eq(&one.rpr, &other.rpr));
    assert!(Rc::ptr_eq(one.p_pr.as_ref().unwrap(), other.p_pr.as_ref().unwrap()));
    assert_eq!(one.lvl_text.len(), 255);
}
