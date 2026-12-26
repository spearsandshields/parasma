//! A small document must stay small: a number it gives makes no more than a page
//! can show, and what it names many times is kept once.
//!
//! The cases are small on purpose, so that what they guard against shows in a
//! test, and even then takes less than 100 MB.

use std::collections::HashSet;
use std::rc::Rc;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::oracle_tests::{build_docx, load_test_fonts};
use crate::test_clock::processor_seconds;
use crate::wml::linebreak::Item;
use crate::wml::page::PageElement;
use crate::{LoadedDoc, Viewer};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A document of `body`, with `parts`, each a kind of relationship and the
/// inside of its root element.
pub(super) fn docx(body: &str, parts: &[(&str, &str)]) -> Vec<u8> {
    const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
    let rels = |inner: &str| format!(r#"<Relationships xmlns="{PACKAGE}/relationships">{inner}</Relationships>"#);
    let word = |root: &str, inner: &str| {
        let root = if root == "header" { "hdr" } else { root };
        format!(r#"<w:{root} xmlns:w="{W}" xmlns:r="{R}">{inner}</w:{root}>"#)
    };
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

pub(super) fn open(body: &str, parts: &[(&str, &str)]) -> Viewer {
    let mut viewer = Viewer::new().expect("Viewer::new");
    load_test_fonts(&mut viewer);
    viewer.load_docx(docx(body, parts)).expect("load_docx");
    viewer
}

/// Every item in the body's lines, after a layout.
fn body_items<T>(viewer: &Viewer, read: impl Fn(&Item) -> T) -> Vec<T> {
    viewer.run_layout_native().expect("layout");
    let pages = viewer.pages.borrow();
    let lines = pages.iter().flat_map(|p| &p.elements).filter_map(|e| match e {
        PageElement::Line(line) => Some(line),
        PageElement::TableRow(_) => None,
    });
    lines.flat_map(|l| &l.segments).flat_map(|s| &s.items).map(read).collect()
}

/// What the first page draws.
pub(super) fn first_page(viewer: &Viewer) -> Vec<DrawCmd> {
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

#[test]
fn the_items_of_a_link_share_its_target() {
    // Four links of 100 runs of three words each: two by their bookmark, one
    // by a field, and one that is longer than a link can be.
    let anchor = |n: usize| "a".repeat(n);
    let runs = "<w:r><w:t>one two three </w:t></w:r>".repeat(100);
    let link = |to: String| format!(r#"<w:p><w:hyperlink w:anchor="{to}">{runs}</w:hyperlink></w:p>"#);
    let field = format!(r#"<w:p><w:fldSimple w:instr="HYPERLINK \l &quot;{}&quot;">{runs}</w:fldSimple></w:p>"#, anchor(5_000));
    let viewer = open(&[link(anchor(8_000)), link(anchor(7_000)), field, link(anchor(8_193))].concat(), &[]);
    let links = body_items(&viewer, |item| item.link.clone());
    assert_eq!(links.iter().flatten().count(), 900);
    let targets: HashSet<(*const u8, usize)> = links.iter().flatten().map(|l| (l.as_ptr(), l.len())).collect();
    assert_eq!(targets.len(), 3);
}

/// A document has a million words, and each stands in the lines of its paragraph,
/// on its page and in what a copy reads.
#[test]
fn the_words_of_a_run_share_its_style() {
    // An item has the rarer things that it can hold in a box: a text box takes
    // 728 bytes, and each word had room for one.
    assert!(std::mem::size_of::<Item>() <= 304, "{}", std::mem::size_of::<Item>());

    let dark = r#"<w:pPr><w:shd w:val="clear" w:color="auto" w:fill="000000"/></w:pPr>"#;
    let run = format!("<w:r><w:t>{}</w:t></w:r>", "one two three ".repeat(100));
    let viewer = open(&format!("<w:p>{run}</w:p><w:p>{dark}{run}</w:p>"), &[]);
    let styles = body_items(&viewer, |item| item.style.clone());
    assert_eq!(styles.len(), 600);
    let (plain, white) = styles.split_at(300);
    assert!(plain.iter().all(|style| Rc::ptr_eq(style, &plain[0])));
    let copied = &viewer.para_meta.borrow()[0].runs;
    assert!(copied.len() == 300 && copied.iter().all(|run| Rc::ptr_eq(&run.style, &plain[0])));
    // Automatic text is white on black, and the words of a line share that.
    assert!(plain[0].color == "#000000" && white.iter().all(|style| style.color == "#FFFFFF"));
    let kept: HashSet<_> = white.iter().map(Rc::as_ptr).collect();
    assert!(kept.len() < 60, "{}", kept.len());
}

/// Each run looked at all the text before it, and a mark in it at all the marks of
/// its kind. A field looked at all the fields around it, and a cell at its row.
#[test]
fn a_paragraph_of_many_runs_and_a_row_of_many_cells_take_their_time_once() {
    let field = r#"<w:r><w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="separate"/></w:r>"#;
    let marks = concat!(
        r#"<w:noBreakHyphen/><w:sym w:font="Wingdings" w:char="F0FC"/><w:t>x</w:t>"#,
        r#"<w:ptab w:relativeTo="margin" w:alignment="right" w:leader="dot"/>"#,
    );
    let runs = [
        "<w:r><w:t>x</w:t></w:r>".repeat(100_000),
        field.repeat(30_000),
        format!("<w:r>{}</w:r>", marks.repeat(30_000)),
    ];
    let runs = runs.concat();
    let columns = r#"<w:gridCol w:w="1"/>"#.repeat(20_000);
    let row = |cells: usize| format!("<w:tr>{}</w:tr>", "<w:tc><w:p/></w:tc>".repeat(cells));
    let spanning = r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="20000"/></w:tcPr><w:p/></w:tc></w:tr>"#.repeat(2_000);
    let table = format!("<w:tbl><w:tblGrid>{columns}</w:tblGrid>{}{}{spanning}</w:tbl>", row(20_000), row(1_024));
    let viewer = open(&format!("<w:p>{runs}</w:p>{table}<w:p/>"), &[]);
    let start = processor_seconds();
    viewer.run_layout_native().expect("layout");
    let took = processor_seconds() - start;
    assert!(took < 15.0, "{took} s");
    let pages = viewer.pages.borrow();
    let widest = pages.iter().flat_map(|p| &p.elements).filter_map(|e| match e {
        PageElement::TableRow(row) => Some(row.cells.len()),
        PageElement::Line(_) => None,
    });
    assert_eq!(widest.max(), Some(1_024));
}

/// Each object that text wraps around looked at all the words of its paragraph, and
/// at all the other objects.
#[test]
fn many_objects_of_one_paragraph_take_their_time_once() {
    const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
    const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let object = format!(concat!(
        r#"<w:r><w:t xml:space="preserve">x </w:t></w:r><w:r><w:drawing><wp:anchor xmlns:wp="{WP}" simplePos="0" behindDoc="0">"#,
        r#"<wp:positionH relativeFrom="page"><wp:posOffset>20000000</wp:posOffset></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>"#,
        r#"<wp:extent cx="9525" cy="9525"/><wp:wrapSquare wrapText="bothSides"/><wp:docPr id="1" name="x"/>"#,
        r#"<a:graphic xmlns:a="{A}"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"/></a:graphic>"#,
        r#"</wp:anchor></w:drawing></w:r>"#,
    ), WP = WP, A = A);
    let viewer = open(&format!("<w:p>{}</w:p>", object.repeat(12_000)), &[]);
    let start = processor_seconds();
    viewer.run_layout_native().expect("layout");
    let took = processor_seconds() - start;
    assert!(took < 15.0, "{took} s");
}

#[test]
fn text_stands_in_so_many_comments() {
    let mark = |kind: &str, i: i64| format!(r#"<w:commentRange{kind} w:id="{i}"/>"#);
    let all = |kind: &str| (0..1_000).map(|i| mark(kind, i)).collect::<String>();
    let text = "<w:r><w:t>one two three </w:t></w:r>";
    let viewer = open(&format!("<w:p>{}{text}{}{text}</w:p>", all("Start"), all("End")), &[]);
    let open_at = body_items(&viewer, |item| (!item.text.is_empty()).then_some(item.comment_ids.len()));
    assert_eq!(open_at.into_iter().flatten().collect::<Vec<_>>(), [64, 64, 64, 0, 0, 0]);
}

#[test]
fn a_running_head_is_a_page_of_text_or_two() {
    let style = r#"<w:style w:type="paragraph" w:styleId="H"><w:name w:val="Head"/><w:rPr><w:sz w:val="2"/></w:rPr></w:style>"#;
    let header = r#"<w:p><w:fldSimple w:instr="STYLEREF Head"><w:r><w:t>x</w:t></w:r></w:fldSimple></w:p>"#;
    let body = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="H"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="header"/></w:sectPr>"#,
        "word ".repeat(2_500)
    );
    let viewer = open(&body, &[("styles", style), ("header", header)]);
    viewer.run_layout_native().expect("layout");
    let pages = viewer.pages.borrow();
    let items = pages[0].header_lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items);
    assert_eq!(items.map(|i| i.text.chars().count()).sum::<usize>(), 10_000);
}

/// `n` sections on pages of their own that each name the header, but for the
/// last, which takes it over.
fn sections_with_the_header(n: usize) -> String {
    r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="header"/></w:sectPr></w:pPr></w:p>"#.repeat(n - 1)
}

/// How many headers the document has in memory.
fn headers_in(viewer: &Viewer) -> usize {
    let LoadedDoc::Wml(doc) = &viewer.loaded else { panic!("a Word document") };
    let headers = doc.sections.iter().flat_map(|s| &s.hdr_ftr.slots).flatten();
    headers.map(Rc::as_ptr).collect::<HashSet<_>>().len()
}

/// A section that names a header has no copy of it, unless text runs from one
/// text box in it to another: then it has, while the copies are small together.
#[test]
fn the_sections_of_a_document_share_their_header() {
    let text = "<w:p><w:r><w:t>Head</w:t></w:r></w:p>";
    assert_eq!(headers_in(&open(&sections_with_the_header(20), &[("header", text)])), 1);

    let shape = |id: u8, next: u8, text: &str| format!(
        r##"<w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml" id="s{id}" style="position:absolute;width:90pt;height:20pt"><v:textbox style="mso-next-textbox:#s{next}"><w:txbxContent>{text}</w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>"##
    );
    let boxes = shape(1, 2, text) + &shape(2, 2, "");
    assert_eq!(headers_in(&open(&sections_with_the_header(20), &[("header", &boxes)])), 20);
    let long = format!("{boxes}<!--{}-->", " ".repeat(3 << 20));
    assert_eq!(headers_in(&open(&sections_with_the_header(20), &[("header", &long)])), 2);
}

/// A picture is held once however many relationships name it, and however they
/// write its path.
#[test]
fn a_picture_is_held_once() {
    let picture = |id: &str| format!(r#"<w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml" style="width:9pt;height:9pt"><v:imagedata r:id="{id}"/></v:shape></w:pict></w:r></w:p>"#);
    let targets = [("a", "media.png"), ("b", "./media.png"), ("c", "x/../media.png")];
    let body: String = targets.iter().map(|(id, _)| picture(id)).collect();
    let rels: String = targets.iter().map(|(id, target)| format!(r#"<Relationship Id="{id}" Type="{R}/image" Target="{target}"/>"#)).collect();
    let mut viewer = Viewer::new().expect("Viewer::new");
    viewer.load_docx(build_docx(&[
        ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#),
        ("_rels/.rels", &format!(r#"<Relationships><Relationship Id="rId1" Type="{R}/officeDocument" Target="word/document.xml"/></Relationships>"#)),
        ("word/document.xml", &format!(r#"<w:document xmlns:w="{W}" xmlns:r="{R}"><w:body>{body}</w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", &format!("<Relationships>{rels}</Relationships>")),
        ("word/media.png", "a picture"),
    ])).expect("load_docx");
    let images = viewer.images.borrow();
    assert_eq!(images.len(), 3);
    assert!(images.values().all(|image| Rc::ptr_eq(&image.data, &images["a"].data)));
}

/// A page has the lines of a header that are on it, and some off it.
#[test]
fn a_header_taller_than_its_page_is_not_whole_on_each() {
    let header = "<w:p><w:r><w:t>line</w:t></w:r></w:p>".repeat(1_000);
    let viewer = open(&sections_with_the_header(4), &[("header", &header)]);
    viewer.run_layout_native().expect("layout");
    let pages = viewer.pages.borrow();
    assert!(pages.len() >= 3);
    for page in pages.iter() {
        assert!((50..200).contains(&page.header_lines.len()), "{} lines", page.header_lines.len());
    }
}
