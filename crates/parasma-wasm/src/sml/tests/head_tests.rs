//! The pictures in the headers and footers of a sheet (§18.3.1.46): on which pages they are, where
//! on the paper, and below what.

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::chart_sheet_tests::chart_sheet;
use super::look_tests::NS;
use super::tab_tests::{package, rel, rels};
use super::window_tests::run_layout_native;
use super::STYLES;

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MARGINS: &str = r#"<pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75" header="0.25" footer="0.5"/>"#;

/// A shape with a picture, which is 60 pixels wide and 30 high.
fn picture(name: &str) -> String {
    shape(name, "width:45pt;height:22.5pt", r#"<v:imagedata o:relid="rId1" o:title="t"/>"#)
}

fn shape(name: &str, style: &str, inside: &str) -> String {
    format!(r##"<v:shape id="{name}" o:spid="_x0000_s1025" type="#_x0000_t75" style="position:absolute;margin-left:0;margin-top:0;{style};z-index:1">{inside}</v:shape>"##)
}

/// A workbook of the sheet `xml` whose headers and footers have `shapes`.
fn book(xml: String, shapes: &str) -> SmlRenderer {
    let kind = if xml.contains("<chartsheet") { "chartsheets" } else { "worksheets" };
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="{REL}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#);
    let types = r#"<v:shapetype id="_x0000_t75" coordsize="21600,21600" o:spt="75" path="m@4@5l@4@11@9@11@9@5xe" filled="f" stroked="f"/>"#;
    let vml = format!(r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office">{types}{shapes}</xml>"#);
    let of_sheet = format!("xl/{kind}/_rels/sheet1.xml.rels");
    let parts = [
        (&*of_sheet, &*rels(&rel("rId9", "vmlDrawing", "../drawings/vmlDrawing1.vml"))),
        ("xl/drawings/vmlDrawing1.vml", &*vml),
        ("xl/drawings/_rels/vmlDrawing1.vml.rels", &*rels(&rel("rId1", "image", "../media/image1.png"))),
        ("xl/media/image1.png", "a picture"),
    ];
    SmlRenderer::from_xlsx(package(&book, STYLES, &[xml], &parts)).expect("a workbook")
}

/// A sheet of 120 rows, which are three pages, with these headers and footers.
fn sheet(settings: &str, texts: &str) -> String {
    let rows = r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="120"><c r="A120"><v>1</v></c></row>"#;
    format!(r#"<worksheet xmlns="{NS}" xmlns:r="{REL}"><sheetData>{rows}</sheetData>{MARGINS}<headerFooter {settings}>{texts}</headerFooter><legacyDrawingHF r:id="rId9"/></worksheet>"#)
}

/// What is drawn on each page of paper that is 816 pixels wide and 1056 high.
fn drawn(r: &SmlRenderer) -> Vec<Vec<DrawCmd>> {
    let fc = calibri_font_cache();
    let (count, pages) = run_layout_native(r, &fc);
    let page = |page: u32| {
        let rec = RecordingPainter::new();
        r.paint_page(&rec, page as usize, &pages, &fc, &Default::default(), None, None).expect("a page");
        rec.take()
    };
    (0..count).map(page).collect()
}

/// Where a page has pictures: how far right and down, how wide and high.
fn pictures(page: &[DrawCmd]) -> Vec<[f64; 4]> {
    let round = |px: &f64| (px * 1000.0).round() / 1000.0;
    let place = |cmd: &DrawCmd| if let DrawCmd::DrawImage { dx, dy, dw, dh, .. } = cmd { Some([dx, dy, dw, dh].map(round)) } else { None };
    page.iter().filter_map(place).collect()
}

fn on_pages(settings: &str, texts: &str, names: &[&str]) -> Vec<Vec<[f64; 4]>> {
    let shapes: String = names.iter().map(|name| picture(name)).collect();
    drawn(&book(sheet(settings, texts), &shapes)).iter().map(|page| pictures(page)).collect()
}

const LEFT: [f64; 4] = [67.2, 24.0, 60.0, 30.0];
const MIDDLE: [f64; 4] = [378.0, 24.0, 60.0, 30.0];
const RIGHT: [f64; 4] = [688.8, 24.0, 60.0, 30.0];
/// Half an inch above the lower edge.
const FOOT: [f64; 4] = [378.0, 1056.0 - 48.0 - 30.0, 60.0, 30.0];

#[test]
fn a_picture_in_the_header_is_on_every_page() {
    let texts = "<oddHeader>&amp;L&amp;G&amp;CText&amp;R&amp;G</oddHeader><oddFooter>&amp;C&amp;G</oddFooter>";
    assert_eq!(on_pages("", texts, &["LH", "CH", "RH", "CF"]), [[LEFT, RIGHT, FOOT]; 3], "the middle asks for none");
}

#[test]
fn a_picture_lies_below_the_cells() {
    let page = &drawn(&book(sheet("", "<oddHeader>&amp;C&amp;G</oddHeader>"), &picture("CH")))[0];
    let at = page.iter().position(|cmd| matches!(cmd, DrawCmd::DrawImage { .. })).expect("a picture");
    let grounds = page[..at].iter().filter(|cmd| matches!(cmd, DrawCmd::FillRect { .. })).count();
    assert_eq!(grounds, 1, "only the paper is below it");
}

#[test]
fn the_first_page_and_the_even_ones_can_have_others() {
    let texts = "<oddHeader>&amp;L&amp;G</oddHeader><evenHeader>&amp;C&amp;G</evenHeader><firstHeader>&amp;R&amp;G</firstHeader>";
    let names = ["LH", "CHEVEN", "RHFIRST"];
    assert_eq!(on_pages("", texts, &names), [[LEFT]; 3]);
    assert_eq!(on_pages(r#"differentFirst="1""#, texts, &names), [[RIGHT], [LEFT], [LEFT]]);
    assert_eq!(on_pages(r#"differentOddEven="1""#, texts, &names), [[LEFT], [MIDDLE], [LEFT]]);
    assert_eq!(on_pages(r#"differentFirst="1" differentOddEven="1""#, texts, &names), [[RIGHT], [MIDDLE], [LEFT]]);
    let none: [Vec<[f64; 4]>; 3] = [vec![], vec![LEFT], vec![LEFT]];
    assert_eq!(on_pages(r#"differentFirst="1""#, "<oddHeader>&amp;L&amp;G</oddHeader>", &names), none, "the first page has none then");
}

#[test]
fn the_text_of_a_header_says_which_pictures_there_are() {
    let asked = |text: &str| on_pages("", &format!("<oddHeader>{text}</oddHeader>"), &["LH", "CH", "RH"])[0].clone();
    assert_eq!(asked("&amp;G"), [MIDDLE], "without a section");
    assert_eq!(asked("&amp;R&amp;&quot;G&amp;G,Bold&quot;&amp;14a&amp;G&amp;Lb"), [RIGHT]);
    assert_eq!(asked("&amp;L&amp;&amp;G&amp;C&amp;K01+000"), [[0.0; 4]; 0], "the letters & and G");
    assert_eq!(asked(""), [[0.0; 4]; 0]);
}

#[test]
fn a_shape_that_is_no_picture_is_left_out() {
    let image = r#"<v:imagedata o:relid="rId1"/>"#;
    for shape in [
        shape("LH", "width:45pt;height:22.5pt", ""),
        shape("LH", "width:45pt", image),
        shape("LH", "width:45pt;height:-1pt", image),
        shape("LH", "width:45pt;height:22.5pt;visibility:hidden", image),
        shape("LH", "width:45pt;height:22.5pt", r#"<v:imagedata o:relid="rId7"/>"#),
        shape("LHX", "width:45pt;height:22.5pt", image),
    ] {
        assert_eq!(pictures(&drawn(&book(sheet("", "<oddHeader>&amp;L&amp;G</oddHeader>"), &shape))[0]), [[0.0; 4]; 0], "{shape}");
    }
    // Of a million shapes only those are read that have the name of one.
    let many = picture("_x0000_s1026").repeat(1_000) + &picture("LH");
    assert_eq!(pictures(&drawn(&book(sheet("", "<oddHeader>&amp;L&amp;G</oddHeader>"), &many))[0]), [LEFT]);
}

#[test]
fn a_chart_sheet_has_them_too() {
    let tail = format!("{MARGINS}<headerFooter><oddHeader>&amp;R&amp;G</oddHeader></headerFooter>");
    let xml = chart_sheet(&tail).replace("</chartsheet>", r#"<legacyDrawingHF r:id="rId9"/></chartsheet>"#);
    let page = &drawn(&book(xml, &picture("RH")))[0];
    // Its page lies on its side, with the margins of the file.
    let [x, y, w, h] = pictures(page)[0];
    assert_eq!([x.round(), y, w, h], [(11.0f64 * 96.0 - 0.7 * 96.0 - 60.0).round(), 24.0, 60.0, 30.0]);
}
