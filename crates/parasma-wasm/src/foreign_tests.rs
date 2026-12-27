//! Files that other programs write: whose parts are named otherwise than their
//! relationships name them (ECMA-376 Part 2), or that lack something the schema
//! requires. What counts is what a page draws of them.

use crate::engine::displaylist::DrawCmd;
use crate::oracle_tests::{build_docx, load_test_fonts};
use crate::{LoadedDoc, Viewer};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
const NAMES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main""#;

/// The entries of a package in their order.
#[derive(Clone)]
struct File(Vec<(String, String)>);

impl File {
    /// A package whose main part is `main`, with `parts` and where the relationships of the
    /// main part lead: the id, the kind, the target.
    fn new(main: &str, kind: &str, parts: &[(&str, &str)], rels: &[(&str, &str, &str)]) -> File {
        let types = format!(
            r#"<Types xmlns="{PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/{main}" ContentType="application/vnd.openxmlformats-officedocument.{kind}.main+xml"/></Types>"#
        );
        let all = |rels: &[(&str, &str, &str)]| {
            let rels: String = rels.iter().map(|(id, kind, target)| format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{target}"/>"#)).collect();
            format!(r#"<Relationships xmlns="{PACKAGE}/relationships">{rels}</Relationships>"#)
        };
        let (folder, name) = main.split_once('/').expect("a folder");
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), types),
            ("_rels/.rels".to_string(), all(&[("rId1", "officeDocument", main)])),
            (format!("{folder}/_rels/{name}.rels"), all(rels)),
        ];
        entries.extend(parts.iter().map(|(name, xml)| (name.to_string(), xml.to_string())));
        File(entries)
    }

    /// The package with each entry changed.
    fn with(&self, change: impl Fn(&str, &str) -> (String, String)) -> File {
        File(self.0.iter().map(|(name, xml)| change(name, xml)).collect())
    }

    /// What its first page or sheet draws: the texts, and the colours that something is
    /// filled with.
    fn drawn(&self) -> Vec<String> {
        self.drawn_in(|xml| xml.as_bytes().to_vec())
    }

    /// The same where `encoded` gives the bytes of each part.
    fn drawn_in(&self, encoded: impl Fn(&str) -> Vec<u8>) -> Vec<String> {
        let parts: Vec<(&str, Vec<u8>)> = self.0.iter().map(|(name, xml)| (&**name, encoded(xml))).collect();
        let bytes = build_docx(&parts);
        let mut viewer = Viewer::new().expect("a viewer");
        load_test_fonts(&mut viewer);
        let is_there = |part: &str| self.0.iter().any(|(name, _)| name.replace('\\', "/").eq_ignore_ascii_case(part));
        let cmds = if is_there("xl/workbook.xml") {
            viewer.load_xlsx(bytes).expect("a workbook");
            viewer.record_grid(0, 0.0, 0.0, 800.0, 400.0, 1.0)
        } else if is_there("ppt/presentation.xml") {
            viewer.load_pptx(bytes).expect("a deck");
            let LoadedDoc::Pml(deck) = &viewer.loaded else { panic!("a deck") };
            let pages = deck.build_pages_for_test(&viewer.font_cache);
            *viewer.pml_pages.borrow_mut() = pages;
            viewer.record_page(0, None)
        } else {
            viewer.load_docx(bytes).expect("a document");
            viewer.run_layout_native().expect("layout");
            viewer.record_page(0, None)
        };
        let (mut color, mut drawn) = (String::new(), Vec::new());
        for cmd in cmds.expect("a page") {
            match cmd {
                DrawCmd::SetFillStyle(css) => color = css.to_ascii_lowercase(),
                DrawCmd::Fill | DrawCmd::FillRect { .. } | DrawCmd::FillOnPixels { .. } => drawn.push(color.clone()),
                // The marks that keep letters from being joined are not of the file.
                DrawCmd::FillText { text, .. } => drawn.push(text.replace('\u{200c}', "")),
                _ => {}
            }
        }
        drawn
    }

    /// The texts among what it draws, in one.
    fn text(&self) -> String {
        self.drawn().into_iter().filter(|mark| !mark.starts_with('#')).collect::<Vec<_>>().join("|")
    }

    fn draws(&self, mark: &str) -> bool {
        self.drawn().iter().any(|drawn| drawn == mark)
    }
}

// ─── The formats ────────────────────────────────────────────────────────────

fn document(body: &str) -> File {
    let xml = format!(r#"<w:document {NAMES}><w:body>{body}</w:body></w:document>"#);
    File::new("word/document.xml", "wordprocessingml.document", &[("word/document.xml", &xml)], &[])
}

fn paragraph(text: &str) -> String {
    format!(r#"<w:p><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#)
}

/// A workbook of one sheet without headings, so that all texts are those of its cells.
fn workbook(styles: &str, strings: &str, cells: &str, after: &str) -> File {
    let xmlns = format!(r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" {NAMES}"#);
    let parts = [
        ("xl/workbook.xml", format!(r#"<workbook {xmlns}><sheets><sheet name="S" sheetId="1" r:id="s"/></sheets></workbook>"#)),
        ("xl/styles.xml", format!("<styleSheet {xmlns}>{styles}</styleSheet>")),
        ("xl/sharedStrings.xml", format!("<sst {xmlns}>{strings}</sst>")),
        ("xl/worksheets/sheet1.xml", format!(r#"<worksheet {xmlns}><sheetViews><sheetView showRowColHeaders="0" workbookViewId="0"/></sheetViews><sheetData>{cells}</sheetData>{after}</worksheet>"#)),
    ];
    let rels = [("s", "worksheet", "worksheets/sheet1.xml"), ("t", "styles", "styles.xml"), ("u", "sharedStrings", "sharedStrings.xml")];
    File::new("xl/workbook.xml", "spreadsheetml.sheet", &parts.each_ref().map(|(name, xml)| (*name, &**xml)), &rels)
}

/// The cells of a row with the numbers from 1 to `count`.
fn numbers(count: usize) -> String {
    let cells: String = ('A'..).zip(1..=count).map(|(column, n)| format!(r#"<c r="{column}1"><v>{n}</v></c>"#)).collect();
    format!(r#"<row r="1">{cells}</row>"#)
}

/// A deck of one slide.
fn deck(objects: &str) -> File {
    let parts = [
        ("ppt/presentation.xml", format!(r#"<p:presentation {NAMES}><p:sldIdLst><p:sldId id="256" r:id="s"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#)),
        ("ppt/slides/slide1.xml", format!("<p:sld {NAMES}><p:cSld><p:spTree>{objects}</p:spTree></p:cSld></p:sld>")),
    ];
    File::new("ppt/presentation.xml", "presentationml.presentation", &parts.each_ref().map(|(name, xml)| (*name, &**xml)), &[("s", "slide", "slides/slide1.xml")])
}

/// A shape an inch high that is filled with red.
fn shape(paragraphs: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="S"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="7315200" cy="914400"/></a:xfrm><a:prstGeom prst="rect"/><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></p:spPr><p:txBody><a:bodyPr/>{paragraphs}</p:txBody></p:sp>"#
    )
}

fn one_of_each() -> [File; 3] {
    [
        document(&paragraph("whole")),
        workbook("", "<si><t>whole</t></si>", r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>"#, ""),
        deck(&shape("<a:p><a:r><a:t>whole</a:t></a:r></a:p>")),
    ]
}

// ─── The names of the parts ─────────────────────────────────────────────────

/// Part names are compared without regard to the case of ASCII letters. A backslash is no
/// part of one, but some programs write `xl\workbook.xml`.
#[test]
fn a_part_is_found_whatever_its_case_and_its_slashes() {
    for file in one_of_each() {
        assert_eq!(file.text(), "whole");
        for change in [
            |name: &str| name.replace('/', "\\"),
            |name: &str| name.to_ascii_lowercase(),
            |name: &str| name.to_ascii_uppercase().replace('/', "\\"),
        ] {
            let changed = file.with(|name, xml| (change(name), xml.to_string()));
            assert_eq!(changed.text(), "whole", "{}", changed.0[2].0);
        }
    }
}

/// The checks of a package see the part that the reader sees: tables in such a one that
/// nest too deep for the stack are cut.
#[test]
fn a_part_with_an_unusual_name_is_checked_too() {
    let tables = "<w:tbl><w:tr><w:tc>".repeat(100) + &paragraph("innermost") + &"</w:tc></w:tr></w:tbl>".repeat(100);
    let file = document(&(paragraph("before") + &tables)).with(|name, xml| (name.to_ascii_uppercase().replace('/', "\\"), xml.to_string()));
    let text = file.text().replace('|', "");
    assert!(text.starts_with("before") && !text.contains("innermost"), "{text}");
}

/// A package must not have such names. The first is the part, for all that read it.
#[test]
fn of_two_entries_with_one_name_the_first_is_the_part() {
    for file in one_of_each() {
        for change in [|name: &str| name.to_ascii_uppercase(), |name: &str| name.replace('/', "\\")] {
            let mut both = file.clone();
            both.0.extend(file.with(|name, xml| (change(name), xml.replace("whole", "other"))).0.into_iter().skip(1));
            assert_eq!(both.text(), "whole");
            both.0.reverse();
            assert_eq!(both.text(), "other");
        }
    }
}

/// A target is read as a path from its part, and `..` never leads out of the package
/// (RFC 3986 §5.2.4). An entry with `..` in its name is no part, so none can stand in for one.
#[test]
fn a_target_leads_to_one_part_however_it_is_written() {
    let main = ["word/document.xml", "xl/workbook.xml", "ppt/presentation.xml"];
    for (file, main) in one_of_each().iter().zip(main) {
        let (folder, name) = main.split_once('/').expect("a folder");
        for target in [
            format!("/{main}"),
            format!("./{folder}//{name}"),
            format!("../../{main}"),
            format!("/{folder}/x/../{name}"),
            format!("{folder}\\{name}"),
            format!("\\{folder}\\x\\..\\{name}"),
        ] {
            let mut changed = file.with(|part, xml| {
                let xml = if part == "_rels/.rels" { xml.replace(&format!("\"{main}\""), &format!("\"{target}\"")) } else { xml.to_string() };
                (part.to_string(), xml)
            });
            assert!(changed.0[1].1.contains(&target));
            for part in [format!("{folder}/x/../{name}"), format!("../../{main}")] {
                changed.0.insert(0, (part, "<x/>".to_string()));
            }
            assert_eq!(changed.text(), "whole", "{target}");
        }
    }
}

/// Of two parts that can be the main one the first is that the package names, for the check
/// of the tables as for the reader.
#[test]
fn the_main_part_is_the_same_one_for_the_check_and_for_the_reader() {
    let tables = "<w:tbl><w:tr><w:tc>".repeat(80) + &paragraph("innermost") + &"</w:tc></w:tr></w:tbl>".repeat(80);
    let deep = document(&(paragraph("before") + &tables));
    let other = document(&paragraph("other")).0.pop().expect("the part").1;
    let second = |target: &str| {
        let more: String = ('a'..='y').map(|id| format!(r#"<Relationship Id="{id}" Type="{REL}/officeDocument" Target="{target}"/>"#)).collect();
        let mut file = deep.with(|name, xml| (name.to_string(), if name == "_rels/.rels" { xml.replace("</Relationships>", &(more.clone() + "</Relationships>")) } else { xml.to_string() }));
        file.0.push(("word/a.xml".to_string(), other.clone()));
        file.text().replace('|', "")
    };
    for text in [second("word/a.xml"), second("nowhere.xml")] {
        assert!(text.starts_with("before") && !text.contains("innermost"), "{text}");
    }
}

/// Some programs put a number after the names of the parts. Only the relationships say what
/// they are.
#[test]
fn the_parts_of_a_document_can_have_any_name() {
    let list = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:rPr><w:shd w:val="clear" w:themeFill="accent1"/></w:rPr><w:t>one</w:t></w:r></w:p>"#;
    let own = |main: &str, folder: &str, n: &str| {
        let parts = [
            (format!("{folder}/{main}{n}.xml"), format!("<w:document {NAMES}><w:body>{list}</w:body></w:document>")),
            (format!("{folder}/numbering{n}.xml"), format!(r#"<w:numbering {NAMES}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="7"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1)"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#)),
            (format!("{folder}/settings{n}.xml"), format!(r#"<w:settings {NAMES}><w:clrSchemeMapping w:accent1="accent2"/></w:settings>"#)),
            (format!("{folder}/theme/theme{n}1.xml"), format!(r#"<a:theme {NAMES}><a:themeElements><a:clrScheme name="T"><a:accent1><a:srgbClr val="0000AA"/></a:accent1><a:accent2><a:srgbClr val="00BB00"/></a:accent2></a:clrScheme></a:themeElements></a:theme>"#)),
        ];
        let targets = [("n", "numbering", format!("numbering{n}.xml")), ("s", "settings", format!("settings{n}.xml")), ("t", "theme", format!("theme/theme{n}1.xml"))];
        File::new(&parts[0].0, "wordprocessingml.document", &parts.each_ref().map(|(name, xml)| (&**name, &**xml)), &targets.each_ref().map(|(id, kind, target)| (*id, *kind, &**target))).drawn()
    };
    let usual = own("document", "word", "");
    assert!(["7)", "one", "#00bb00"].iter().all(|mark| usual.iter().any(|drawn| drawn == mark)), "{usual:?}");
    assert_eq!(own("document", "word", "2"), usual);
    assert_eq!(own("main", "text", ""), usual);
}

/// The relationships of a header are its own, and their paths begin at its folder.
#[test]
fn a_picture_of_a_header_can_be_in_another_folder() {
    let picture = r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="952500" cy="952500"/><a:graphic><a:graphicData uri="p"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip r:embed="p"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let body = paragraph("whole") + r#"<w:sectPr><w:headerReference w:type="default" r:id="h"/></w:sectPr>"#;
    for target in ["media/i.png", "../word/media/i.png", "/word/media/i.png", r"..\word\media\i.png"] {
        let parts = [
            ("word/document.xml", format!("<w:document {NAMES}><w:body>{body}</w:body></w:document>")),
            ("word/header1.xml", format!("<w:hdr {NAMES}>{picture}</w:hdr>")),
            ("word/_rels/header1.xml.rels", format!(r#"<Relationships><Relationship Id="p" Type="{REL}/image" Target="{target}"/></Relationships>"#)),
            ("word/media/i.png", "a picture".to_string()),
        ];
        let file = File::new("word/document.xml", "wordprocessingml.document", &parts.each_ref().map(|(name, xml)| (*name, &**xml)), &[("h", "header", "header1.xml")]);
        let parts: Vec<(&str, Vec<u8>)> = file.0.iter().map(|(name, xml)| (&**name, xml.clone().into_bytes())).collect();
        let mut viewer = Viewer::new().expect("a viewer");
        viewer.load_docx(build_docx(&parts)).expect("a document");
        assert_eq!(viewer.images.borrow().len(), 1, "{target}");
    }
}

#[test]
fn the_parts_of_the_package_itself_can_have_a_prefix() {
    for file in one_of_each() {
        let changed = file.with(|name, xml| {
            let is_of_package = name.ends_with(".rels") || name.starts_with('[');
            let xml = xml.replace("</", "</ns0:").replace("<R", "<ns0:R").replace("<T", "<ns0:T").replace("<D", "<ns0:D").replace("<O", "<ns0:O").replace("xmlns=", "xmlns:ns0=");
            (name.to_string(), if is_of_package { xml } else { file.0.iter().find(|part| part.0 == name).expect("the part").1.clone() })
        });
        assert!(changed.0[1].1.starts_with("<ns0:Relationships xmlns:ns0="));
        assert_eq!(changed.text(), "whole");
    }
}

// ─── The encoding ───────────────────────────────────────────────────────────

fn utf_16(xml: &str) -> Vec<u8> {
    format!("\u{FEFF}{xml}").encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Part 2 allows a part in UTF-16. XML 1.0 §4.3.3 has the declaration name any other
/// encoding than UTF-8, and some programs write that of their system.
#[test]
fn a_part_can_be_in_another_encoding() {
    for file in one_of_each() {
        let file = file.with(|name, xml| (name.to_string(), xml.replace("whole", "S\u{e9}rie N\u{ba}")));
        let shown = file.drawn();
        assert!(shown.iter().any(|mark| mark.contains('\u{e9}')), "{shown:?}");
        assert_eq!(file.drawn_in(utf_16), shown);
        let latin = |xml: &str| format!(r#"<?xml version="1.0" encoding="ISO-8859-1"?>{xml}"#).chars().map(|c| u8::try_from(c).expect("in ISO-8859-1")).collect();
        assert_eq!(file.drawn_in(latin), shown);
    }
}

/// The check of the package sees the elements of such a part too: otherwise tables that nest
/// too deep for the stack would go by it.
#[test]
fn a_part_in_another_encoding_is_checked_too() {
    let nested = |levels: usize| "<w:tbl><w:tr><w:tc>".repeat(levels) + &paragraph("innermost") + &"</w:tc></w:tr></w:tbl>".repeat(levels);
    let text = document(&(paragraph("before") + &nested(100))).drawn_in(utf_16).concat();
    assert!(text.contains("before") && !text.contains("innermost"), "{text}");
    let parts = [("a.xml", utf_16(&"<a>".repeat(300)))];
    let checked = crate::package_limits::check(&build_docx(&parts), crate::package_limits::Holds::Text);
    assert_eq!(checked, Err(crate::package_limits::PackageLimit::Depth { part: "a.xml".into() }));
}

// ─── The depth ──────────────────────────────────────────────────────────────

/// Elements that nest too deep for the stack cost themselves and what is in them, in any part.
#[test]
fn only_what_nests_too_deep_is_left_out() {
    let nested = |open: &str, inner: &str, close: &str| open.repeat(300) + inner + &close.repeat(300);
    let word = document(&(paragraph("before") + &nested("<w:sdt><w:sdtContent>", &paragraph("innermost"), "</w:sdtContent></w:sdt>") + &paragraph("after")));
    assert_eq!(word.text(), "before|after");
    let group = "<p:grpSp><p:nvGrpSpPr/><p:grpSpPr/>";
    let text = |text: &str| shape(&format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>"));
    let slide = deck(&(text("before") + &nested(group, &text("innermost"), "</p:grpSp>") + &text("after")));
    assert_eq!(slide.text(), "before|after");
    let row = |n: u32, inside: &str| format!(r#"<row r="{n}"><c r="A{n}" t="inlineStr"><is>{inside}</is></c></row>"#);
    let cells = row(1, "<t>before</t>") + &row(2, &nested("<r>", "<t>innermost</t>", "</r>")) + &row(3, "<t>after</t>");
    let strings = format!("<si><t>unused</t>{}</si>", nested("<a>", "", "</a>"));
    assert_eq!(workbook("", &strings, &cells, &nested("<x>", "", "</x>")).text(), "before|after");
}

// ─── References ─────────────────────────────────────────────────────────────

/// XML 1.0 §4.1: a character stands for itself, or for its number, in text and in an
/// attribute alike. What it gives is not read again.
#[test]
fn a_character_can_be_written_as_its_number() {
    let text = "5 &#8364; &#x26; &amp;amp;";
    let shown = "5 \u{20AC} & &amp;";
    let word = document(&paragraph(text));
    let cells = format!(r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>{text}</t></is></c></row><row r="3"><c r="A3" t="str"><v>{text}</v></c></row>"#);
    let book = workbook("", &format!("<si><t>{text}</t></si>"), &cells, "");
    let slide = deck(&shape(&format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>")));
    assert_eq!(word.text().replace('|', ""), shown);
    assert_eq!(book.text(), [shown; 3].join("|"));
    assert_eq!(slide.text().replace('|', ""), shown);

    let styles = r#"<numFmts><numFmt numFmtId="164" formatCode="0 &quot;&#8364; &amp;amp;&quot;"/></numFmts><cellXfs><xf/><xf numFmtId="164"/></cellXfs>"#;
    assert_eq!(workbook(styles, "", r#"<row r="1"><c r="A1" s="1"><v>5</v></c></row>"#, "").text(), "5 \u{20AC} &amp;");
    let bullet = deck(&shape(r#"<a:p><a:pPr marL="342900" indent="-342900"><a:buChar char="&#8364;"/></a:pPr><a:r><a:t>x</a:t></a:r></a:p>"#));
    assert_eq!(bullet.text(), "\u{20AC}|x");
    let words = document(r##"<w:p><w:r><w:pict xmlns:v="urn:schemas-microsoft-com:vml"><v:shape type="#_x0000_t136" style="width:60pt;height:&#50;0pt"><v:textpath string="5 &#8364; &#x26; &amp;amp;"/></v:shape></w:pict></w:r></w:p>"##);
    assert_eq!(words.text(), shown);
}

/// XML 1.0 does not allow every number as a character (§2.2, §4.1). A reference to one of the
/// others gives nothing, and the file opens.
#[test]
fn a_reference_to_no_character_costs_nothing_else() {
    let text = "a&#0;b&#x1F;c&#xD800;d&#xFFFF;e&#1114112;f";
    let row = format!(r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>{text}</t></is></c></row>"#);
    let styles = format!(r#"<numFmts><numFmt numFmtId="164" formatCode="&quot;{text}&quot;"/></numFmts><cellXfs><xf/><xf numFmtId="164"/></cellXfs>"#);
    let number = r#"<row r="3"><c r="A3" s="1"><v>5</v></c></row>"#;
    assert_eq!(workbook(&styles, &format!("<si><t>{text}</t></si>"), &(row + number), "").text(), "abcdef|abcdef|abcdef");
    let mark = format!(r##"<w:p><w:r><w:pict xmlns:v="urn:schemas-microsoft-com:vml"><v:shape type="#_x0000_t136" style="width:60pt;height:20pt"><v:textpath string="{text}"/></v:shape></w:pict></w:r></w:p>"##);
    for file in [document(&paragraph(text)), document(&mark), deck(&shape(&format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>")))] {
        assert_eq!(file.text().replace('|', ""), "abcdef");
    }
}

/// XML 1.0 §2.7: what stands in CDATA is text, and nothing in it is markup.
#[test]
fn a_text_can_stand_in_cdata() {
    let text = "a <![CDATA[<b> &amp; ]]>&amp; c";
    let shown = "a <b> &amp; & c";
    let word = document(&paragraph(text));
    let slide = deck(&shape(&format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>")));
    assert_eq!(word.text().replace('|', ""), shown);
    assert_eq!(slide.text().replace('|', ""), shown);
    let cells = format!(r#"<row r="1"><c r="A1" t="s"><v><![CDATA[0]]></v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>{text}</t></is></c></row><row r="3"><c r="A3" t="str"><v>{text}</v></c></row>"#);
    let book = workbook("", &format!("<si><t>{text}</t></si>"), &cells, "");
    assert_eq!(book.text(), [shown; 3].join("|"));
}

/// The rules of a sheet are read from its markup as it is written.
#[test]
fn the_formula_of_a_rule_can_be_written_in_any_way() {
    let styles = r#"<dxfs><dxf><fill><patternFill><bgColor rgb="FF00FF00"/></patternFill></fill></dxf></dxfs>"#;
    let colored = |formula: &str, cells: &str| {
        let rule = format!(r#"<conditionalFormatting sqref="A1"><cfRule type="expression" dxfId="0" priority="1"><formula>{formula}</formula></cfRule></conditionalFormatting>"#);
        let newer = format!(r#"<extLst><ext><x14:conditionalFormattings xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:conditionalFormatting><x14:cfRule type="expression" priority="1"><xm:f>{formula}</xm:f><x14:dxf><fill><patternFill><bgColor rgb="FF00FF00"/></patternFill></fill></x14:dxf></x14:cfRule><xm:sqref>{cells}</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#);
        [rule, newer].map(|after| workbook(styles, "", &numbers(1), &after).draws("#00ff00"))
    };
    assert_eq!(colored("A1&lt;2", "A1"), [true; 2]);
    assert_eq!(colored("A1&lt;1", "A1"), [false; 2]);
    assert_eq!(colored("&#65;1&#x3C;2", "&#x41;1"), [true; 2]);
    assert_eq!(colored("<![CDATA[A1<2]]>", "<![CDATA[A1]]>"), [true; 2]);
}

/// Neither the styles of a document nor its properties are needed to read it.
#[test]
fn a_document_opens_without_the_parts_that_it_only_names() {
    let names = [("s", "styles", "styles.xml"), ("t", "settings", "settings.xml"), ("n", "numbering", "numbering.xml"), ("f", "footnotes", "footnotes.xml")];
    let xml = format!("<w:document {NAMES}><w:body>{}</w:body></w:document>", paragraph("whole"));
    let file = File::new("word/document.xml", "wordprocessingml.document", &[("word/document.xml", &xml)], &names);
    assert_eq!(file.text(), "whole");
}

// ─── Something is missing ───────────────────────────────────────────────────

/// §17.6.11, §17.4.37, §17.18.36: a table without properties and grid, margins without one of
/// them, and a header of no known kind, which is then that of all pages.
#[test]
fn a_document_is_read_without_what_it_lacks() {
    let table = format!("<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>", paragraph("cell"));
    let section = r#"<w:sectPr><w:headerReference w:type="odd" r:id="h"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:left="1440" w:header="720"/></w:sectPr>"#;
    let run = r#"<w:p><w:r><w:rPr><w:b/><w:sz/><w:shd w:val="clear" w:fill="FF0000"/><w:color/></w:rPr><w:t>bold</w:t></w:r></w:p>"#;
    let body = format!(r#"<w:document {NAMES}><w:body>{run}{table}{section}</w:body></w:document>"#);
    let header = format!("<w:hdr {NAMES}>{}</w:hdr>", paragraph("head"));
    let parts = [("word/document.xml", &*body), ("word/header1.xml", &*header)];
    let file = File::new("word/document.xml", "wordprocessingml.document", &parts, &[("h", "header", "header1.xml")]);
    let mut texts: Vec<_> = file.text().split('|').map(str::to_string).collect();
    texts.sort();
    assert_eq!(texts, ["bold", "cell", "head"]);
    assert!(file.draws("#ff0000"), "the property after the one without a value");
}

/// The formats that a rule can give a cell: 0 fills it with red.
const RED: &str = r#"<fonts><font><sz val="11"/><name val="Arimo"/></font></fonts><cellXfs><xf/></cellXfs><dxfs count="1"><dxf><fill><patternFill><bgColor rgb="FFFF0000"/></patternFill></fill></dxf></dxfs>"#;

/// §18.3.1.10: a rule without `priority` applies, and a threshold (§18.3.1.11) of no known
/// kind is left out without the rules beside it.
#[test]
fn a_rule_is_read_without_what_it_lacks() {
    let rule = |rules: &str| format!(r#"<conditionalFormatting sqref="A1:C1">{rules}</conditionalFormatting>"#);
    let red = r#"<cfRule type="expression" dxfId="0"><formula>A1=2</formula></cfRule>"#;
    let sheet = |rules: &str| workbook(RED, "", &numbers(3), &rule(rules));
    let count = |file: File| file.drawn().iter().filter(|mark| *mark == "#ff0000").count();
    assert_eq!(count(sheet(red)), 1, "no priority");
    for beside in [
        r#"<cfRule type="colorScale" priority="2"><colorScale><cfvo/><cfvo type="no such"/><color rgb="FF00FF00"/><color rgb="FF0000FF"/></colorScale></cfRule>"#,
        r#"<cfRule type="dataBar" priority="2"><dataBar><cfvo type="min"/><cfvo type="max"/></dataBar></cfRule>"#,
        r#"<cfRule type="iconSet" priority="2"><iconSet><cfvo/><cfvo/><cfvo/></iconSet></cfRule>"#,
    ] {
        let file = sheet(&format!("{}{beside}", red.replace("dxfId", r#"priority="1" dxfId"#)));
        assert_eq!(count(file.clone()), 1, "{beside}");
        assert_eq!(file.text(), "1|2|3");
    }
}

/// A run without `t` (§18.4.4), and a font without the number of its size (§18.8.22) or a cell
/// format in a choice of markup (Part 3 §7.5).
#[test]
fn a_workbook_is_read_without_what_it_lacks() {
    let strings = r#"<si><r><rPr><b/><sz val="11"/></rPr></r><r><rPr><sz/><rFont val="Arimo"/></rPr><t>one</t></r></si><si><t>two</t></si>"#;
    let cells = r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>"#;
    assert_eq!(workbook("", strings, cells, "").text(), "one|two");

    let fill = |color: &str| format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="FF{color}"/></patternFill></fill>"#);
    let styles = |first: &str, xfs: &str| format!(r#"<fonts>{first}</fonts><fills><fill/><fill/>{}{}</fills><cellXfs>{xfs}</cellXfs>"#, fill("FF0000"), fill("00FF00"));
    let filled = r#"<row r="1"><c r="A1" s="1"><v>1</v></c><c r="B1" s="2"><v>2</v></c></row>"#;
    let xfs = r#"<xf/><xf fillId="2"/><xf fillId="3"/>"#;
    let without_size = workbook(&styles(r#"<font><sz/><name val="Arimo"/></font>"#, xfs), "", filled, "");
    assert!(without_size.draws("#ff0000") && without_size.draws("#00ff00"), "the other parts of the style sheet are read");

    let choice = r#"<xf/><mc:AlternateContent><mc:Choice Requires="x14"><xf fillId="3" extra="1"/></mc:Choice><mc:Fallback><xf fillId="2"/></mc:Fallback></mc:AlternateContent><xf fillId="3"/>"#;
    let marks = workbook(&styles(r#"<font><name val="Arimo"/></font>"#, choice), "", filled, "").drawn();
    let colors: Vec<_> = marks.iter().filter(|mark| ["#ff0000", "#00ff00"].contains(&&***mark)).collect();
    assert_eq!(colors, ["#ff0000", "#00ff00"], "the second format counts, and the third is still the third");
}

/// §18.18.11: a date as ISO 8601 text.
#[test]
fn a_date_cell_shows_its_date() {
    let styles = r#"<cellXfs><xf/><xf numFmtId="14"/></cellXfs>"#;
    let cells = r#"<row r="1"><c r="A1" s="1" t="d"><v>2020-02-29</v></c><c r="B1" t="s"><v>0</v></c></row>"#;
    let text = workbook(styles, "<si><t>after</t></si>", cells, "").text();
    assert_eq!(text.split('|').last(), Some("after"));
    assert!(text.contains("2020"), "{text}");
}

/// §21.1.3.2, §21.1.3.18: a table whose columns or rows do not say how large they are, and
/// text properties that lack a value (§21.1.2.4.3, §21.1.2.3.7).
#[test]
fn a_slide_is_read_without_what_it_lacks() {
    let table = |grid: &str, row: &str| {
        let cell = |text: &str| format!("<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></a:txBody></a:tc>");
        deck(&format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="3" name="T"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="3657600" cy="914400"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblGrid>{grid}</a:tblGrid><a:tr {row}>{}{}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
            cell("one"),
            cell("two")
        ))
    };
    let whole = table(r#"<a:gridCol w="1828800"/><a:gridCol w="1828800"/>"#, r#"h="914400""#);
    assert_eq!(whole.text(), "one|two");
    assert_eq!(table("<a:gridCol/><a:gridCol/>", r#"h="914400""#).text(), "one|two");
    assert_eq!(table(r#"<a:gridCol w="1828800"/><a:gridCol w="1828800"/>"#, "").text(), "one|two");

    let paragraphs = r#"<a:p><a:pPr><a:buChar/></a:pPr><a:r><a:rPr><a:solidFill><a:srgbClr/></a:solidFill><a:latin/></a:rPr><a:t>one</a:t></a:r></a:p><a:p><a:pPr><a:buAutoNum/></a:pPr><a:r><a:t>two</a:t></a:r></a:p>"#;
    let slide = deck(&shape(paragraphs));
    assert_eq!(slide.text(), "one|two");
    assert!(slide.draws("#ff0000"));
}
