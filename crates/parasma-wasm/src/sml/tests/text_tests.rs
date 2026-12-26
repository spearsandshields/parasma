//! The text of cells as the file writes it: escapes, white space, cells and rows that
//! do not say where they are, dates in ISO 8601, and Strict workbooks. The values were
//! measured in Excel for Mac, but for those that a comment names.

use crate::sml::text::read;
use crate::sml::SmlRenderer;

use super::look_tests::views;
use super::{build_xlsx, calibri_font_cache, CONTENT_TYPES, ROOT_RELS, WORKBOOK, WORKBOOK_RELS};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// A workbook with the shared strings `strings` and the rows `rows`. Format 1 is a date
/// with its time.
fn package(strings: &str, rows: &str) -> [(&'static str, String); 7] {
    let formats = r#"<numFmts count="1"><numFmt numFmtId="170" formatCode="yyyy\-mm\-dd\ hh:mm"/></numFmts><cellXfs><xf/><xf numFmtId="170"/></cellXfs>"#;
    [
        ("[Content_Types].xml", CONTENT_TYPES.into()),
        ("_rels/.rels", ROOT_RELS.into()),
        ("xl/workbook.xml", WORKBOOK.into()),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS.into()),
        ("xl/styles.xml", format!(r#"<styleSheet xmlns="{NS}">{formats}</styleSheet>"#)),
        ("xl/sharedStrings.xml", format!(r#"<sst xmlns="{NS}">{strings}</sst>"#)),
        ("xl/worksheets/sheet1.xml", format!(r#"<worksheet xmlns="{NS}"><cols><col min="1" max="1" width="20"/></cols><sheetData>{rows}</sheetData></worksheet>"#)),
    ]
}

fn open(parts: &[(&str, String)]) -> SmlRenderer {
    let parts: Vec<_> = parts.iter().map(|(name, xml)| (*name, xml.as_str())).collect();
    super::roomy(SmlRenderer::from_xlsx(build_xlsx(&parts)).expect("from_xlsx"))
}

/// The texts of all cells, on the grid and on paper, where both have the same.
fn shown(r: &SmlRenderer) -> Vec<String> {
    let texts = views(r, &calibri_font_cache()).map(|view| view.texts.into_iter().map(|t| t.text).collect::<Vec<_>>());
    assert_eq!(texts[0], texts[1], "the grid and paper");
    texts[0].clone()
}

/// The readouts of the cells of the first row, for the formula bar.
fn raw(r: &SmlRenderer) -> Vec<String> {
    let page = &r.paginate_all(&calibri_font_cache())[0];
    page.cells.iter().map(|cell| cell.value.bar_text().to_string()).collect()
}

#[test]
fn an_escape_is_the_character_that_it_names() {
    for (written, meant) in [
        ("one_x000D__x000A_two", "one\r\ntwo"),
        ("A_x0042_C", "ABC"),
        ("_x005F_x0041_", "_x0041_"),
        // From here on by the standard alone.
        ("_x000d_", "\r"),
        ("__x0041__x0042__", "_AB_"),
        ("_x_x0041_", "_xA"),
        ("a_xb _x12 _x+041_ _x00é_ _x0041", "a_xb _x12 _x+041_ _x00é_ _x0041"),
        ("_xD83D__xDE00_ _xD83D_!", "\u{1F600} \u{FFFD}!"),
        ("", ""),
    ] {
        assert_eq!(&*read(written), meant, "{written}");
    }
}

#[test]
fn all_that_a_cell_can_hold_a_text_in_is_read_so() {
    let row = r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="inlineStr"><is><t>B_x0042_</t></is></c><c r="E1" t="str"><f>x</f><v>C_x0042_</v></c><c r="G1" t="inlineStr"><is><r><t>D_x00</t></r><r><t>42_</t></r></is></c></row>"#;
    let r = open(&package("<si><t>A_x0042_</t></si>", row));
    assert_eq!(shown(&r), ["AB", "BB", "CB", "D_x0042_"], "an escape does not go from run to run");
    assert_eq!(raw(&r), ["AB", "BB", "CB", "D_x0042_"]);
}

#[test]
fn a_text_loses_the_white_space_at_its_ends_unless_it_asks_to_keep_it() {
    let strings = concat!(
        "<si><t>  lead</t></si>",
        r#"<si><t xml:space="preserve">  lead</t></si>"#,
        r#"<si><r><t>one </t></r><r><t xml:space="default"> two</t></r></si>"#,
        "<si><t>\r\n\tin\n line \n</t></si>",
        "<si><t> </t></si><si><t/></si>",
        "<si><t> <![CDATA[ c </t> ]]> </t></si>",
    );
    let cells: String = "ABCDEFG".chars().zip(0..).map(|(col, at)| format!(r#"<c r="{col}1" t="s"><v>{at}</v></c>"#)).collect();
    let inline = r#"<c r="H1" t="inlineStr"><is><t> i &amp; j </t></is></c><c r="I1" t="inlineStr"><is><t xml:space='preserve'> k </t></is></c>"#;
    let r = open(&package(strings, &format!(r#"<row r="1">{cells}{inline}</row>"#)));
    // CDATA is not white space, whatever is around it.
    assert_eq!(raw(&r), ["lead", "  lead", "onetwo", "in\n line", "", "", "  c </t>  ", "i & j", " k "]);
}

/// Not measured. Such a character is a box in some fonts.
#[test]
fn no_control_character_is_drawn() {
    let row = r#"<row r="1"><c r="A1" t="inlineStr"><is><t>a_x0007_b_x0009_c_x000D__x000A_d_x000D_e</t></is></c></row>"#;
    let r = open(&package("", row));
    assert_eq!(shown(&r), ["a b c de"]);
    assert_eq!(raw(&r), ["a\u{7}b\tc\r\nd\re"], "the formula bar and a copy have it as it is");
}

#[test]
fn a_cell_or_a_row_that_does_not_say_where_it_is_follows_the_one_before() {
    let at = |r: &SmlRenderer| {
        let page = &r.paginate_all(&calibri_font_cache())[0];
        let place = |cell: &crate::sml::grid::PageCell| (cell.ref_a1.clone(), cell.text.get().into_owned());
        page.cells.iter().map(place).collect::<Vec<_>>()
    };
    let cell = |at: &str, value: u32| format!("<c{at}><v>{value}</v></c>");
    let row = [cell(r#" r="B1""#, 1), cell("", 2), cell("", 3), cell(r#" r="G1""#, 4), cell("", 5)].concat();
    let named = |cells: &[(&str, &str)]| cells.iter().map(|(at, text)| (at.to_string(), text.to_string())).collect::<Vec<_>>();
    let r = open(&package("", &format!(r#"<row r="1">{row}</row>"#)));
    assert_eq!(at(&r), named(&[("B1", "1"), ("C1", "2"), ("D1", "3"), ("G1", "4"), ("H1", "5")]));
    assert_eq!(shown(&r), ["1", "2", "3", "4", "5"]);
    // By the same rule, not measured: rows, and a cell after one that is not on the grid.
    let r = open(&package("", &format!("<row>{}</row><row>{}</row>", cell("", 1), cell(r#" r="ZZZZ2""#, 2) + &cell("", 3))));
    assert_eq!(at(&r), named(&[("A1", "1"), ("A2", "3")]));
    assert_eq!(shown(&r), ["1", "3"], "on paper too, where no row has a number");
}

#[test]
fn a_date_in_iso_8601_is_the_number_that_it_stands_for() {
    let cell = |at: &str, format: u8, date: &str| format!(r#"<c r="{at}1" s="{format}" t="d"><v>{date}</v></c>"#);
    let row = [
        cell("A", 1, "2024-01-01T18:00:00"),
        cell("C", 0, "2024-01-01"),
        // Not measured, but Excel counts so: the standard has 2 for this day (§18.17.4.1).
        cell("E", 0, "1900-01-01"),
        cell("G", 0, "1900-03-01"),
        cell("I", 0, "08:30"),
    ];
    let mut package = package("", &format!(r#"<row r="1">{}</row>"#, row.concat()));
    assert_eq!(shown(&open(&package)), ["2024-01-01 18:00", "45292", "1", "61", "08:30"]);
    package[2].1 = WORKBOOK.replace("<sheets>", r#"<workbookPr date1904="1"/><sheets>"#);
    assert_eq!(shown(&open(&package))[..2], ["2024-01-01 18:00", "43830"]);
}

#[test]
fn a_strict_workbook_opens() {
    let mut package = package("<si><t>shared</t></si>", r#"<row r="1"><c r="A1" s="1" t="d"><v>2024-01-01T18:00:00</v></c><c r="C1" t="s"><v>0</v></c></row>"#);
    for (_, xml) in &mut package {
        *xml = xml
            .replace("http://schemas.openxmlformats.org/spreadsheetml/2006/", "http://purl.oclc.org/ooxml/spreadsheetml/")
            .replace("http://schemas.openxmlformats.org/officeDocument/2006/", "http://purl.oclc.org/ooxml/officeDocument/");
    }
    assert!(package[1].1.contains("purl.oclc.org") && package[5].1.contains("purl.oclc.org"));
    assert_eq!(shown(&open(&package)), ["2024-01-01 18:00", "shared"]);
}

#[test]
fn the_name_of_a_sheet_is_read_like_a_text() {
    let mut package = package("", r#"<row r="1"/>"#);
    package[2].1 = WORKBOOK.replace("Sheet1", "&quot;A&quot;_x000a_");
    let page = &open(&package).paginate_all(&calibri_font_cache())[0];
    assert_eq!(&*page.sheet_name, "\"A\"\n");
}
