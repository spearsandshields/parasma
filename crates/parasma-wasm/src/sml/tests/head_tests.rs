//! The headers and footers of a sheet (§18.3.1.46): on which pages they are, where on the paper, how
//! they look, and what their codes stand for.

use crate::engine::color::apply_excel_tint;
use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::SmlRenderer;
use crate::{LoadedDoc, Viewer};

use super::calibri_font_cache;
use super::chart_sheet_tests::chart_sheet;
use super::look_tests::NS;
use super::page_setup_tests::{cut, drawn as drawn_on, margins, opened, sheet as cells, sml};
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
        r.paint_page(&rec, page as usize, &pages, &fc, &Default::default(), None, None, None).expect("a page");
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

// ─── Texts ───────────────────────────────────────────────────────────────────

/// A text on paper, with its font, its colour, where its first letter is and how large one of its
/// pixels.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    text: String,
    font: String,
    color: String,
    at: (f64, f64),
    scale: f64,
}

/// The texts of the headers and footers on a page.
fn seen(viewer: &Viewer, page: u32) -> Vec<Seen> {
    let (mut font, mut color) = (String::new(), String::new());
    let mut all = Vec::new();
    for (cmd, (x0, y0, scale)) in drawn_on(viewer, page, None) {
        match cmd {
            DrawCmd::SetFont(name) => font = name.split("pt \"").map(|part| part.split('"').next().expect("a name")).collect::<Vec<_>>().join(" "),
            DrawCmd::SetFillStyle(name) => color = name,
            DrawCmd::FillText { text, x, y } if !text.contains('|') => {
                all.push(Seen { text, font: font.clone(), color: color.clone(), at: (x0 + x * scale, y0 + y * scale), scale });
            }
            _ => {}
        }
    }
    all
}

/// A sheet of 120 rows, which are three pages of Letter, with these headers and footers.
fn long(before: &str, settings: &str, texts: &str) -> Viewer {
    opened(&[cells(120, 1, &format!(r#"{}{before}<headerFooter {settings}>{texts}</headerFooter>"#, margins(["1", "0.5", "1", "1"])))])
}

/// What each page of it shows, one after another. Spaces are not drawn.
fn on_each(viewer: &Viewer) -> Vec<String> {
    (0..cut(viewer).len()).map(|page| joined(&seen(viewer, page as u32))).collect()
}

fn joined(all: &[Seen]) -> String {
    all.iter().map(|one| one.text.replace(' ', "")).collect()
}

/// The same in a file with a name.
fn named(name: &str, texts: &str) -> Viewer {
    let mut viewer = long("", "", texts);
    let LoadedDoc::Sml(renderer) = &mut viewer.loaded else { panic!("a workbook") };
    renderer.set_file_name(name);
    viewer
}

/// The first page of it with the header `text`.
fn header(text: &str) -> Vec<Seen> {
    seen(&long("", "", &format!("<oddHeader>{text}</oddHeader>")), 0)
}

fn shown(text: &str) -> String {
    joined(&header(text))
}

#[test]
fn a_header_has_three_sections() {
    let viewer = long("", "", "<oddHeader>&amp;Lone&amp;Ctwo&amp;Rthree</oddHeader><oddFooter>foot</oddFooter>");
    let all = seen(&viewer, 0);
    assert_eq!(all.iter().map(|one| &*one.text).collect::<Vec<_>>(), ["one", "two", "three", "foot"]);
    // Between the margins, from 96 to 768. Each of these words is 20 to 40 pixels wide.
    for (one, starts) in all.iter().zip([96.0..96.1, 412.0..422.0, 728.0..748.0, 412.0..422.0]) {
        assert!(starts.contains(&one.at.0), "{one:?}");
        assert_eq!((&*one.font, &*one.color, one.scale), ("normal normal 11 Calibri", "#000000", 1.0));
    }
    // 0.3 inch from the edges. The first line hangs from there, and the last one stands there.
    assert!((28.8 + 8.0..28.8 + 18.0).contains(&all[0].at.1), "{:?}", all[0]);
    assert!((1056.0 - 28.8 - 6.0..1056.0 - 28.8).contains(&all[3].at.1), "{:?}", all[3]);
}

#[test]
fn a_section_can_come_twice_and_goes_on_then() {
    // The example of the standard.
    assert_eq!(shown("&amp;LA&amp;CD&amp;RG&amp;LB&amp;CE&amp;RH"), "ABDEGH");
    let bold = header("&amp;L&amp;Bone&amp;Rtwo&amp;Lthree");
    let looks: Vec<_> = bold.iter().map(|one| (&*one.text, one.font.contains("bold") || one.font.contains("700"))).collect();
    assert_eq!(looks, [("onethree", true), ("two", false)]);
    assert_eq!(shown("alone"), "alone", "in the middle");
}

#[test]
fn the_codes_stand_for_what_the_page_is() {
    assert_eq!(on_each(&long("", "", "<oddFooter>Page &amp;P of &amp;N</oddFooter>")), ["Page1of3", "Page2of3", "Page3of3"]);
    assert_eq!(shown("&amp;P+100|&amp;P-5 &amp;P+ &amp;P-x".replace('|', "/").as_str()), "101/-41+1-x");
    assert_eq!([shown("&amp;A"), shown("Smith &amp;&amp; Sons"), shown("&amp;")], ["S1", "Smith&Sons", ""]);
    assert_eq!(shown("a&amp;Fb&amp;Zc&amp;Gd&amp;qe&amp;"), "abcde", "nothing is known of these");
    let viewer = named("Budget 2026.xlsx", "<oddHeader>&amp;Z&amp;F &amp;A</oddHeader>");
    assert_eq!(joined(&seen(&viewer, 0)), "Budget2026.xlsxS1");
    let viewer = named(&"é".repeat(100_000), "<oddHeader>&amp;F</oddHeader>");
    assert_eq!(joined(&seen(&viewer, 0)).chars().count(), 255);
    assert_eq!(shown("on &amp;D"), "on", "nobody has said the time");
}

#[test]
fn a_date_is_the_one_at_which_the_workbook_was_opened() {
    let viewer = long("", "", "<oddHeader>&amp;D, &amp;T</oddHeader>");
    // 2025-12-23, 14:26:40.
    sml(&viewer).set_now(crate::field::DateTime::local_at(1_766_500_000_000, 0));
    assert_eq!(on_each(&viewer), ["12/23/2025,2:26PM"; 3]);
}

#[test]
fn the_pages_can_begin_with_another_number() {
    let texts = "<oddHeader>odd &amp;P</oddHeader><evenHeader>even &amp;P</evenHeader>";
    let numbered = |setup: &str, settings: &str| on_each(&long(&format!("<pageSetup {setup}/>"), settings, texts));
    assert_eq!(numbered(r#"firstPageNumber="7" useFirstPageNumber="1""#, ""), ["odd7", "odd8", "odd9"]);
    assert_eq!(numbered(r#"firstPageNumber="8" useFirstPageNumber="1""#, r#"differentOddEven="1""#), ["even8", "odd9", "even10"]);
    assert_eq!(numbered(r#"firstPageNumber="7""#, ""), ["odd1", "odd2", "odd3"], "it has to be switched on");
    assert_eq!(numbered(r#"firstPageNumber="4294967295" useFirstPageNumber="1""#, "")[2], "odd4294967297");
    assert_eq!(numbered(r#"firstPageNumber="-1" useFirstPageNumber="1""#, "")[0], "odd1");
}

#[test]
fn a_page_without_its_own_header() {
    let both = r#"differentFirst="1" differentOddEven="1""#;
    assert_eq!(on_each(&long("", both, "<oddHeader>odd</oddHeader><oddFooter>/foot</oddFooter><evenFooter>/even</evenFooter>")), ["", "odd/even", "odd/foot"], "the first one has none, an even one that of the odd ones");
    assert_eq!(on_each(&long("", both, "<firstHeader>first</firstHeader>")), ["first", "", ""]);
    assert_eq!(on_each(&long("", "", "<firstHeader>first</firstHeader><evenHeader>even</evenHeader>")), [""; 3], "nobody asked for them");
}

#[test]
fn a_header_can_have_many_looks() {
    // The size, how slanted and how bold it is, and the colour.
    let looks = |text: &str| {
        let look = |one: Seen| {
            let font: Vec<&str> = one.font.split(' ').collect();
            (one.text, font[2].parse().expect("a size"), [font[0] == "italic", font[1] == "bold"], one.color)
        };
        header(text).into_iter().map(look).collect::<Vec<(String, u32, [bool; 2], String)>>()
    };
    let look = |text: &str, size: u32, is: [bool; 2], color: &str| (text.to_string(), size, is, color.to_string());
    assert_eq!(
        looks("a&amp;18b&amp;&quot;Calibri,Bold&quot;c&amp;KFF0000d&amp;&quot;-,Regular&quot;e"),
        [
            look("a", 11, [false, false], "#000000"),
            look("b", 18, [false, false], "#000000"),
            look("c", 18, [false, true], "#000000"),
            look("d", 18, [false, true], "#ff0000"),
            look("e", 18, [false, false], "#ff0000"),
        ]
    );
    assert_eq!(looks("&amp;&quot;-,bold ITALIC&quot;a")[0].2, [true, true]);
    // In another language the type is left out, and the text is not.
    assert_eq!(looks("&amp;&quot;-,Félkövér&quot;a"), [look("a", 11, [false, false], "#000000")]);
    assert_eq!(looks("&amp;Ba&amp;Bb&amp;Ic").iter().map(|one| one.2).collect::<Vec<_>>(), [[false, true], [false, false], [true, false]]);
    // Sizes that no font has.
    assert_eq!([looks("&amp;0a")[0].1, looks("&amp;99999999999999999999 a")[0].1], [1, 409]);
}

#[test]
fn a_colour_can_be_one_of_the_theme() {
    let color = |code: &str| header(&format!("&amp;K{code}a")).into_iter().map(|one| (one.text, one.color)).next().expect("a text");
    assert_eq!(color("00B050"), ("a".into(), "#00b050".into()));
    let broken = ["12", "GG0000", "+1+1+1", "01+0x0", "ü0000"].map(color);
    assert_eq!(broken.map(|(text, color)| (text.len() > 1, color)), [(); 5].map(|()| (true, "#000000".to_string())), "the text shows as it is");
    let darker = apply_excel_tint("#4472C4", -0.24).to_lowercase();
    assert_eq!([color("04+000"), color("04-024"), color("99+000")].map(|(_, color)| color), ["#4472c4".to_string(), darker, "#000000".into()]);
}

#[test]
fn lines_are_drawn_under_and_through_a_text() {
    let bars = |text: &str| {
        let viewer = long("", "", &format!("<oddHeader>{text}</oddHeader>"));
        drawn_on(&viewer, 0, None).iter().filter(|(cmd, _)| matches!(cmd, DrawCmd::FillOnPixels { .. } | DrawCmd::Stroke | DrawCmd::FillRect { .. })).count() - 1
    };
    assert_eq!([bars("a"), bars("&amp;Ua"), bars("&amp;Ea"), bars("&amp;Sa"), bars("&amp;U&amp;Ua"), bars("&amp;E&amp;Ua")], [0, 1, 1, 1, 0, 0]);
}

#[test]
fn a_header_has_lines_and_wraps() {
    let lines = header("one\ntwo_x000D_\n_x000a_three");
    let (first, second, third) = (lines[0].at.1, lines[1].at.1, lines[2].at.1);
    assert_eq!(lines.iter().map(|one| &*one.text).collect::<Vec<_>>(), ["one", "two", "three"]);
    assert!((third - second - 2.0 * (second - first)).abs() < 0.1, "{lines:?}");
    let long = header(&"word ".repeat(80));
    assert!(long.len() > 2 && long.iter().all(|one| (95.0..768.0).contains(&one.at.0)), "{long:?}");
}

#[test]
fn a_header_is_scaled_with_its_sheet_if_it_says_so() {
    let first = |settings: &str| seen(&long(r#"<pageSetup scale="50"/>"#, settings, "<oddHeader>&amp;La&amp;Rb</oddHeader>"), 0);
    let (scaled, whole) = (first(""), first(r#"scaleWithDoc="0""#));
    assert_eq!([scaled[0].scale, whole[0].scale], [0.5, 1.0]);
    assert_eq!([scaled[0].at.0, whole[0].at.0], [96.0; 2], "between the margins, both");
    let below = |one: &Seen| one.at.1 - 28.8;
    assert!((below(&scaled[0]) - below(&whole[0]) / 2.0).abs() < 0.01, "as far from the edge");
    assert!((768.0 - scaled[1].at.0 - (768.0 - whole[1].at.0) / 2.0).abs() < 0.6, "{scaled:?} {whole:?}");
}

#[test]
fn a_header_can_go_by_the_paper_and_not_by_its_margins() {
    let lefts = |settings: &str| seen(&long("", settings, "<oddHeader>&amp;La</oddHeader>"), 0)[0].at.0;
    assert_eq!([lefts(""), lefts(r#"alignWithMargins="1""#), lefts(r#"alignWithMargins="0""#).round()], [96.0, 96.0, 67.0]);
}

#[test]
fn a_picture_is_scaled_and_placed_as_the_text_is() {
    let at = |settings: &str| {
        let xml = sheet(settings, "<oddHeader>&amp;L&amp;G</oddHeader>").replace("<headerFooter", r#"<pageSetup scale="50"/><headerFooter"#).replace(r#"left="0.7""#, r#"left="2""#);
        pictures(&drawn(&book(xml, &picture("LH")))[0])
    };
    assert_eq!(at(""), [[192.0, 24.0, 30.0, 15.0]]);
    assert_eq!(at(r#"scaleWithDoc="0" alignWithMargins="0""#), [[67.2, 24.0, 60.0, 30.0]]);
}

/// The app asks for the fonts that a workbook names, and loads them before it draws.
#[test]
fn the_fonts_of_a_header_are_asked_for() {
    let families = sml(&long("", r#"differentOddEven="1""#, "<evenFooter>&amp;&quot;Lora,Bold&quot;x &amp;&quot;Unused,Bold&quot;</evenFooter>")).font_families();
    assert_eq!(families.iter().filter(|name| ["Lora", "Unused"].contains(&&***name)).collect::<Vec<_>>(), ["Lora"]);
}

#[test]
fn a_chart_sheet_has_the_texts_too() {
    let xml = chart_sheet(&format!("{MARGINS}<headerFooter><oddHeader>&amp;A, &amp;P of &amp;N</oddHeader></headerFooter>"));
    let texts: String = drawn(&book(xml, ""))[0].iter().filter_map(|cmd| if let DrawCmd::FillText { text, .. } = cmd { Some(&**text) } else { None }).collect();
    assert!(texts.ends_with("S, 1of 1"), "{texts}");
}

/// What a header costs does not grow with what its file has.
#[test]
fn a_header_of_any_length_has_an_end() {
    let shown = |text: &str| header(text).iter().map(|one| one.text.chars().count()).sum::<usize>();
    assert!(shown(&"a ".repeat(500_000)) <= 1_024);
    assert!(shown(&"&amp;A&amp;P+999999999999".repeat(50_000)) <= 1_024);
    assert!(shown(&"&amp;Ba&amp;Ib".repeat(50_000)) <= 1_024);
    assert!(shown(&"_x0041_".repeat(100_000)) <= 1_024);
    let lines = header(&"a\n".repeat(100_000));
    assert!(lines.len() <= 512, "{}", lines.len());
    // A header that is farther from the edge than the paper is high.
    let far = opened(&[cells(1, 1, r#"<pageMargins left="1" right="1" top="1" bottom="1" header="99" footer="99"/><headerFooter><oddHeader>a</oddHeader><oddFooter>b</oddFooter></headerFooter>"#)]);
    assert!(seen(&far, 0).len() <= 2);
}
