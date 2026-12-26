//! Which sheet a workbook opens on, which ones can be seen, and the colour of their
//! tabs (§18.2.19, §18.2.30, §18.3.1.93).

use crate::sml::SheetWarning;
use crate::sml::SmlRenderer;

use super::look_tests::NS;
use super::{build_xlsx, color_ctx_tests::THEME1, CONTENT_TYPES, ROOT_RELS, STYLES};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const EMPTY: &str = "<sheetData/>";

/// A workbook with `head` before its list of sheets. Each sheet has its `state`,
/// if that is not empty, and what is in its part.
fn workbook(head: &str, sheets: &[(&str, &str)]) -> SmlRenderer {
    workbook_with(THEME1, head, sheets)
}

fn workbook_with(theme: &str, head: &str, sheets: &[(&str, &str)]) -> SmlRenderer {
    let listed: String = (sheets.iter().zip(1..))
        .map(|((state, _), n)| {
            let state = if state.is_empty() { String::new() } else { format!(r#" state="{state}""#) };
            format!(r#"<sheet name="S{n}" sheetId="{n}"{state} r:id="rId{n}"/>"#)
        })
        .collect();
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="{REL}">{head}<sheets>{listed}</sheets></workbook>"#);
    let parts: Vec<_> = sheets.iter().map(|(_, xml)| format!(r#"<worksheet xmlns="{NS}">{xml}</worksheet>"#)).collect();
    open(&book, STYLES, &parts, &[("xl/theme/theme1.xml", theme)])
}

pub(super) fn rel(id: &str, kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{target}"/>"#)
}

pub(super) fn rels(all: &str) -> String {
    format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#)
}

/// A workbook of its part `book`, its style sheet, the parts of its sheets and `others`.
pub(super) fn open(book: &str, styles: &str, sheets: &[String], others: &[(&str, &str)]) -> SmlRenderer {
    super::roomy(SmlRenderer::from_xlsx(package(book, styles, sheets, others)).expect("from_xlsx"))
}

/// The relationship of a workbook to those who wrote its threads.
const PERSONS: &str = r#"<Relationship Id="pe" Type="http://schemas.microsoft.com/office/2017/10/relationships/person" Target="persons/person.xml"/>"#;

/// Its file. The root element of a sheet says which kind of a sheet it is.
pub(super) fn package(book: &str, styles: &str, sheets: &[String], others: &[(&str, &str)]) -> Vec<u8> {
    let kinds = sheets.iter().map(|xml| ["chartsheet", "dialogsheet"].into_iter().find(|kind| xml.contains(&format!("<{kind}"))).unwrap_or("worksheet"));
    let names: Vec<_> = kinds.clone().zip(1..).map(|(kind, n)| format!("xl/{kind}s/sheet{n}.xml")).collect();
    let book_rels: String = (kinds.zip(&names).zip(1..))
        .map(|((kind, name), n)| rel(&format!("rId{n}"), kind, name.trim_start_matches("xl/")))
        .chain([rel("st", "styles", "styles.xml"), rel("th", "theme", "theme/theme1.xml")])
        .chain(others.iter().any(|(path, _)| path.starts_with("xl/persons/")).then(|| PERSONS.to_string()))
        .collect();
    let book_rels = rels(&book_rels);
    let mut parts = vec![
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", book),
        ("xl/_rels/workbook.xml.rels", &book_rels),
        ("xl/styles.xml", styles),
    ];
    parts.extend(others);
    parts.extend(names.iter().map(String::as_str).zip(sheets.iter().map(String::as_str)));
    build_xlsx(&parts)
}

fn saved_on(tab: &str) -> String {
    format!(r#"<bookViews><workbookView activeTab="{tab}" firstSheet="1"/></bookViews>"#)
}

#[test]
fn a_workbook_opens_on_the_sheet_it_was_saved_on() {
    let three = [("", EMPTY); 3];
    assert_eq!(workbook("", &three).active_sheet(), 0, "it does not say");
    assert_eq!(workbook("<bookViews><workbookView/></bookViews>", &three).active_sheet(), 0);
    assert_eq!(workbook(&saved_on("2"), &three).active_sheet(), 2);
    let windows = r#"<bookViews><workbookView activeTab="1"/><workbookView activeTab="2"/></bookViews>"#;
    assert_eq!(workbook(windows, &three).active_sheet(), 1, "the first of two windows");
    for none in ["3", "4294967295", "4294967296", "-1", "x"] {
        assert_eq!(workbook(&saved_on(none), &three).active_sheet(), 0, "{none} is no sheet");
    }
}

#[test]
fn a_workbook_does_not_open_on_a_sheet_that_is_hidden() {
    let sheets = [("hidden", EMPTY), ("", EMPTY), ("veryHidden", EMPTY), ("visible", EMPTY), ("odd", EMPTY)];
    let r = workbook(&saved_on("2"), &sheets);
    let states: Vec<_> = (0..5).map(|sheet| r.sheet_state(sheet).to_string()).collect();
    assert_eq!(states, ["hidden", "visible", "veryHidden", "visible", "visible"]);
    assert_eq!(r.active_sheet(), 1, "the first one to be seen");
    assert_eq!(workbook(&saved_on("3"), &sheets).active_sheet(), 3);
    assert_eq!(workbook("", &sheets).active_sheet(), 1, "the first sheet is hidden");
}

#[test]
fn a_workbook_of_hidden_sheets_opens_all_the_same() {
    let sheets = [("hidden", EMPTY), ("veryHidden", EMPTY)];
    assert_eq!(workbook(&saved_on("1"), &sheets).active_sheet(), 1);
    assert_eq!(workbook(&saved_on("7"), &sheets).active_sheet(), 0);
    assert_eq!(workbook("", &[]).active_sheet(), 0, "nor does one without sheets do harm");
}

#[test]
fn a_sheet_that_is_left_out_does_not_shift_the_others() {
    // The first part has no cells and is no chart sheet: `activeTab` counts it.
    let sheets = [("", "<drawing/>"), ("hidden", EMPTY), ("", EMPTY), ("", EMPTY)];
    let r = workbook(&saved_on("3"), &sheets);
    assert!(matches!(r.warnings(), [SheetWarning::SheetDropped { sheet: 0, .. }]));
    assert_eq!(r.indexes.iter().map(|sheet| &*sheet.name).collect::<Vec<_>>(), ["S2", "S3", "S4"]);
    assert_eq!([0, 1, 2].map(|sheet| r.sheet_state(sheet).to_string()), ["hidden", "visible", "visible"]);
    assert_eq!(r.active_sheet(), 2, "S4");
    assert_eq!(workbook(&saved_on("0"), &sheets).active_sheet(), 1, "S3, the first one to be seen");
}

#[test]
fn a_workbook_is_read_by_the_names_without_their_prefix() {
    // Excel puts what only newer versions know before the views.
    let book = format!(
        r#"<x:workbook xmlns:x="{NS}" xmlns:d="{REL}" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:AlternateContent><mc:Choice Requires="x15"><x:bookViews><x:workbookView activeTab="0"/></x:bookViews></mc:Choice></mc:AlternateContent><x:bookViews><x:workbookView activeTab="1"/></x:bookViews><x:sheets><x:sheet name="A" sheetId="1" state="hidden" d:id="rId1"/><x:sheet name="B" sheetId="2" d:id="rId2"/></x:sheets></x:workbook>"#
    );
    let sheet = format!(
        r#"<x:worksheet xmlns:x="{NS}"><x:sheetPr><x:tabColor rgb="FF00B050"/></x:sheetPr><x:sheetViews><x:sheetView showZeros="0" workbookViewId="0"/></x:sheetViews><x:sheetData/></x:worksheet>"#
    );
    let picture = r#"<xdr:wsDr><xdr:oneCellAnchor><xdr:from><xdr:col>0</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>0</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx="9525" cy="9525"/><xdr:pic><xdr:blipFill><a:blip r:embed="rId1"/></xdr:blipFill></xdr:pic></xdr:oneCellAnchor></xdr:wsDr>"#;
    let r = open(&book, STYLES, &[sheet.clone(), sheet], &[
        ("xl/worksheets/_rels/sheet2.xml.rels", &rels(&rel("rId1", "drawing", "../drawings/drawing1.xml"))),
        ("xl/drawings/drawing1.xml", picture),
        ("xl/drawings/_rels/drawing1.xml.rels", &rels(&rel("rId1", "image", "../media/one.png"))),
        ("xl/media/one.png", "0123456789"),
    ]);
    assert_eq!(r.sheet_state(0).to_string(), "hidden");
    assert_eq!((r.active_sheet(), r.tab_color(1).as_deref()), (1, Some("#00B050")));
    assert!(!r.indexes[1].view.zeros);
    assert_eq!(r.drawings["B"].len(), 1, "and its picture is found");
}

#[test]
fn a_tab_has_its_colour() {
    let colors = [
        r#"rgb="FFFF0000""#,
        r#"theme="4""#,
        r#"theme="4" tint="0.5999""#,
        r#"indexed="10""#,
        r#"auto="1""#,
        r#"indexed="64""#,
        r#"theme="99""#,
    ];
    let sheets = colors.map(|color| format!("<sheetPr><tabColor {color}/></sheetPr>{EMPTY}"));
    let sheets: Vec<_> = sheets.iter().map(|xml| ("", &**xml)).chain([("", EMPTY)]).collect();
    let r = workbook("", &sheets);
    let tinted = crate::engine::color::apply_excel_tint("4472C4", 0.5999);
    let has: Vec<_> = (0..sheets.len()).map(|sheet| r.tab_color(sheet)).collect();
    let wanted = ["#FF0000", "#4472C4", &tinted, "#FF0000"].map(|color| Some(color.to_string()));
    assert_eq!(has[..4], wanted);
    assert_eq!(has[4..], [None, None, None, None], "none of its own, and one that the workbook does not have");
}

#[test]
fn a_theme_with_no_colour_for_a_tab_gives_it_none() {
    // An app can put what it gets into a style of its page.
    let theme = THEME1.replace("4472C4", "red;x:url(//a)").replace("ED7D31", "GGGGGG");
    let sheets = [4, 5, 6].map(|n| format!(r#"<sheetPr><tabColor theme="{n}"/></sheetPr>{EMPTY}"#));
    let r = workbook_with(&theme, "", &sheets.each_ref().map(|xml| ("", &**xml)));
    assert_eq!([0, 1, 2].map(|sheet| r.tab_color(sheet)), [None, None, Some("#A5A5A5".into())]);
}
