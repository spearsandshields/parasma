//! Links on a sheet: which one a click follows, and which place in the workbook it names.

use std::cell::Cell;

use crate::sml::grid::gutter_dims;
use crate::sml::model::parse_a1;
use crate::{LoadedDoc, Viewer};

use super::chart_sheet_tests::{at, chart_sheet};
use super::look_tests::NS;
use super::object_tests::{between, emu_box, group, rect, shape, solid, COL, RECT, RED, ROW};
use super::shape_text_tests::{fonts, text_body};
use super::tab_tests::{package, rel, rels};
use super::window_tests::poll_ready;
use super::STYLES;

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The relationships of each sheet and its drawing: `rId1` is the drawing or a picture, and
/// the others are links.
const LINKS: [(&str, &str); 6] = [
    ("web", "https://a.test/?x=1&amp;y=2"),
    ("mail", "mailto:a@a.test"),
    ("run", "https://run.test/"),
    ("on", "https://on.test/"),
    ("place", "#'My Sheet'!B2"),
    ("gone", "#Nowhere!B2"),
];

/// A workbook of `sheets`, each with its attributes and its part, laid out as an app shows
/// it. `names` are those that it defines, and `anchors` what is drawn on each of its sheets
/// that has a drawing.
fn opened(sheets: &[(&str, String)], names: &str, anchors: &str) -> Viewer {
    let listed: String = (sheets.iter().zip(1..)).map(|((attributes, _), n)| format!(r#"<sheet {attributes} sheetId="{n}" r:id="rId{n}"/>"#)).collect();
    let book = format!(r#"<workbook xmlns="{NS}" xmlns:r="{REL}"><sheets>{listed}</sheets><definedNames>{names}</definedNames></workbook>"#);
    let drawing = format!(
        r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{REL}">{anchors}</xdr:wsDr>"#
    );
    let links: String = LINKS.iter().map(|(id, target)| rel(id, "hyperlink", target)).collect();
    let of_sheet = rels(&format!("{}{links}", rel("rId1", "drawing", "../drawings/drawing1.xml")));
    let of_drawing = rels(&format!("{}{links}", rel("rId1", "image", "../media/image1.png")));
    let paths: Vec<_> = (sheets.iter().zip(1..))
        .map(|((_, xml), n)| format!("xl/{}s/_rels/sheet{n}.xml.rels", if xml.contains("<chartsheet") { "chartsheet" } else { "worksheet" }))
        .collect();
    let mut parts = vec![
        ("xl/drawings/drawing1.xml", &*drawing),
        ("xl/drawings/_rels/drawing1.xml.rels", &*of_drawing),
        ("xl/media/image1.png", "a picture"),
    ];
    parts.extend(paths.iter().map(|path| (&**path, &*of_sheet)));
    let parts_of_sheets: Vec<_> = sheets.iter().map(|(_, xml)| xml.clone()).collect();
    let mut viewer = Viewer::new().expect("viewer");
    viewer.font_cache = fonts();
    viewer.load_xlsx(package(&book, STYLES, &parts_of_sheets, &parts)).expect("a workbook");
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    poll_ready(book.run_layout(&viewer.sml_pages, &Cell::new(0), &viewer.font_cache, |_| Ok(()))).expect("layout");
    viewer
}

/// A sheet that is written as far as H30, with `views` before its columns and `rest` after its cells.
fn sheet(views: &str, rest: &str) -> String {
    let cells = r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="30"><c r="H30"><v>1</v></c></row>"#;
    format!(r#"<worksheet xmlns="{NS}" xmlns:r="{REL}">{views}<sheetData>{cells}</sheetData>{rest}</worksheet>"#)
}

/// A sheet with `links`, each of its cells and the other attributes.
fn linked(links: &[(&str, &str)]) -> String {
    let links: String = links.iter().map(|(cells, rest)| format!(r#"<hyperlink ref="{cells}" {rest}/>"#)).collect();
    sheet("", &format!("<hyperlinks>{links}</hyperlinks>"))
}

/// One sheet on which `anchors` are drawn, over cells that all lead to `https://on.test/`.
fn drawn(anchors: &str) -> Viewer {
    let rest = r#"<hyperlinks><hyperlink ref="A1:H30" r:id="on"/></hyperlinks><drawing r:id="rId1"/>"#;
    opened(&[(r#"name="S""#, sheet("", rest)), (r#"name="My Sheet""#, sheet("", ""))], "", anchors)
}

/// The link at a point of the content of a grid that is not scrolled.
fn at_px(viewer: &Viewer, sheet: usize, (x, y): (i64, i64)) -> Option<String> {
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    let (left, top) = book.ensure_geom(sheet, &viewer.font_cache).expect("geometry").geom.gutters();
    viewer.link_under(sheet, Some((0.0, 0.0)), (left + x as f64, top + y as f64)).map(|link| link.to_string())
}

/// The link at a point of a page, from the corner of its cells.
fn on_paper(viewer: &Viewer, page: usize, (x, y): (i64, i64)) -> Option<String> {
    let at = {
        let page = &viewer.sml_pages.borrow()[page];
        let headings = gutter_dims(page);
        let (x, y, ..) = page.on_paper.outside((headings.0 + x as f64, headings.1 + y as f64, 0.0, 0.0));
        (x, y)
    };
    viewer.link_under(page, None, at).map(|link| link.to_string())
}

/// The link of a cell, by a point in it.
fn on_cell(viewer: &Viewer, sheet: usize, cell: &str) -> Option<String> {
    let (col, row) = parse_a1(cell).expect("a cell");
    at_px(viewer, sheet, ((col as i64 - 1) * COL + 9, (row as i64 - 1) * ROW + 9))
}

fn is(link: &str) -> Option<String> {
    Some(link.to_string())
}

// ─── Cells ───────────────────────────────────────────────────────────────────

#[test]
fn a_cell_has_the_link_that_the_sheet_gives_it() {
    let links = [("A1", r#"r:id="web""#), ("B2", r#"r:id="mail" tooltip="write""#), ("C3", r#"r:id="on" location="part""#), ("D4", r#"location="S!H30" display="there""#), ("E5", r#"r:id="none""#), ("F6", "")];
    let viewer = opened(&[(r#"name="S""#, linked(&links))], "", "");
    let link = |cell| on_cell(&viewer, 0, cell);
    assert_eq!(link("A1"), is("url:https://a.test/?x=1&y=2"));
    assert_eq!(link("B2"), is("url:mailto:a@a.test"), "an empty cell");
    assert_eq!(link("C3"), is("url:https://on.test/#part"));
    assert_eq!(link("D4"), is("anchor:'S'!H30"));
    assert_eq!([link("E5"), link("F6"), link("G7")], [None, None, None]);
    assert_eq!(viewer.link_under(0, Some((0.0, 0.0)), (2.0, 2.0)), None, "the headings");
    assert_eq!(viewer.link_under(9, Some((0.0, 0.0)), (99.0, 99.0)), None, "no such sheet");
}

#[test]
fn a_link_can_be_on_whole_columns_and_on_merged_cells() {
    let merged = r#"<mergeCells count="1"><mergeCell ref="D4:F6"/></mergeCells>"#;
    let links = r#"<hyperlinks><hyperlink ref="B1:B1048576" r:id="web"/><hyperlink ref="B2:C3" r:id="mail"/><hyperlink ref="D4" r:id="on"/><hyperlink ref="E5" r:id="web"/><hyperlink ref="$H$1:$H$2" r:id="run"/></hyperlinks>"#;
    let viewer = opened(&[(r#"name="S""#, sheet("", &format!("{merged}{links}")))], "", "");
    let link = |cell| on_cell(&viewer, 0, cell);
    assert_eq!([link("B1"), link("B2"), link("B30")], [(); 3].map(|()| is("url:https://a.test/?x=1&y=2")), "the first of two");
    assert_eq!(link("C2"), is("url:mailto:a@a.test"));
    assert_eq!([link("D4"), link("E5"), link("F6")], [(); 3].map(|()| is("url:https://on.test/")), "one cell to the reader");
    assert_eq!(link("H2"), is("url:https://run.test/"));
}

#[test]
fn a_link_is_where_its_cell_shows() {
    let views = r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="1" topLeftCell="B2" state="frozen"/></sheetView></sheetViews>"#;
    let links = r#"<hyperlinks><hyperlink ref="A1" r:id="web"/><hyperlink ref="D6" r:id="mail"/></hyperlinks>"#;
    let viewer = opened(&[(r#"name="S""#, sheet(views, links))], "", "");
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    let (left, top) = book.ensure_geom(0, &viewer.font_cache).expect("geometry").geom.gutters();
    // Two columns and four rows further, B2 of the view shows D6, and A1 stays.
    let scrolled = |x: i64, y: i64| {
        let scroll = ((2 * COL) as f64, (4 * ROW) as f64);
        viewer.link_under(0, Some(scroll), (left + x as f64, top + y as f64)).map(|link| link.to_string())
    };
    assert_eq!(scrolled(9, 9), is("url:https://a.test/?x=1&y=2"));
    assert_eq!(scrolled(COL + 9, ROW + 9), is("url:mailto:a@a.test"));
    assert_eq!(scrolled(9, ROW + 9), None);
}

#[test]
fn a_printed_page_has_the_links_of_its_cells_and_shapes() {
    let anchors = between((4, 4), (6, 6), &with_link("web", &solid(RED)));
    for scale in [100, 60] {
        let rest = format!(r#"<hyperlinks><hyperlink ref="A1:H30" r:id="mail"/></hyperlinks><pageSetup scale="{scale}"/><drawing r:id="rId1"/>"#);
        let viewer = opened(&[(r#"name="S""#, sheet("", &rest))], "", &anchors);
        let on_page = |x: i64, y: i64| on_paper(&viewer, 0, (x, y));
        assert_eq!(on_page(9, 9), is("url:mailto:a@a.test"));
        assert_eq!(on_page(5 * COL, 5 * ROW), is("url:https://a.test/?x=1&y=2"));
        assert_eq!([on_page(-5, 9), on_page(9, 31 * ROW)], [None, None], "beside the cells");
    }
}

#[test]
fn a_title_that_a_page_repeats_has_its_links() {
    let anchors = between((7, 0), (8, 1), &with_link("run", &solid(RED)));
    let rest = r#"<hyperlinks><hyperlink ref="G1" r:id="web"/><hyperlink ref="G20" r:id="mail"/></hyperlinks><pageSetup scale="130"/><drawing r:id="rId1"/>"#;
    let names = r#"<definedName name="_xlnm.Print_Area" localSheetId="0">S!$A$1:$B$2,S!$G$20:$H$30</definedName><definedName name="_xlnm.Print_Titles" localSheetId="0">S!$1:$2</definedName>"#;
    let viewer = opened(&[(r#"name="S""#, sheet("", rest))], names, &anchors);
    let on_page = |x: i64, y: i64| on_paper(&viewer, 1, (x, y));
    assert_eq!([on_page(9, 9), on_page(9, 2 * ROW + 9)], [is("url:https://a.test/?x=1&y=2"), is("url:mailto:a@a.test")]);
    assert_eq!(on_page(COL + 9, 9), is("url:https://run.test/"), "a shape on it");
    assert_eq!([on_page(9, ROW + 9), on_page(9, 13 * ROW + 9)], [None, None]);
}

// ─── Formulas ────────────────────────────────────────────────────────────────

/// A sheet of these cells from top to bottom, each with its name, its formula and a value, and
/// `rest` after them. One without a formula has a text.
fn worked_out(cells: &[(&str, &str, &str)], rest: &str) -> String {
    let (mut rows, mut last) = (String::new(), 0);
    for (name, formula, value) in cells {
        let row = parse_a1(name).expect("a cell").1;
        if row != last {
            rows += &format!(r#"{}<row r="{row}">"#, if last > 0 { "</row>" } else { "" });
            last = row;
        }
        let formula = if formula.is_empty() || formula.starts_with('<') { formula.to_string() } else { format!("<f>{formula}</f>") };
        rows += &format!(r#"<c r="{name}" t="str">{formula}<v>{value}</v></c>"#);
    }
    format!(r#"<worksheet xmlns="{NS}" xmlns:r="{REL}"><sheetData>{rows}</row></sheetData>{rest}</worksheet>"#)
}

/// What the cells A1, A2 and so on of a sheet lead to that have these formulas. Its row 30 has
/// the text `b.test` in B, the number 7 in C and a formula without a result in D.
fn made(formulas: &[&str]) -> Vec<Option<String>> {
    let values = r#"<row r="30"><c r="B30" t="str"><v>b.test</v></c><c r="C30"><v>7</v></c><c r="D30"><f>NOW()</f></c></row>"#;
    let names: Vec<_> = (1..=formulas.len()).map(|row| format!("A{row}")).collect();
    let cells: Vec<_> = names.iter().zip(formulas).map(|(name, formula)| (&**name, *formula, "https://shown.test/")).collect();
    let xml = worked_out(&cells, "").replace("</sheetData>", &format!("{values}</sheetData>"));
    let viewer = opened(&[(r#"name="S""#, xml), (r#"name="My Sheet""#, sheet("", ""))], "", "");
    names.iter().map(|name| on_cell(&viewer, 0, name)).collect()
}

#[test]
fn a_cell_leads_where_its_formula_says() {
    let links = made(&[
        r#"HYPERLINK("https://a.test/?x=1&amp;y=2","go")"#,
        r#" hyperlink( "mailto:a@a.test" ) "#,
        r#"HYPERLINK(B30,"go")"#,
        r#"HYPERLINK("https://"&amp;$B$30&amp;"/?id="&amp;C30,IF(C30&gt;1,"many","one"))"#,
        r##"HYPERLINK("#'My Sheet'!B2","go")"##,
        r#"HYPERLINK("https://a.test/(,)&amp;amp;","a, b")"#,
    ]);
    let all = ["url:https://a.test/?x=1&y=2", "url:mailto:a@a.test", "url:b.test", "url:https://b.test/?id=7", "anchor:'My Sheet'!B2", "url:https://a.test/(,)&amp;"];
    assert_eq!(links, all.map(is));
}

#[test]
fn a_formula_whose_address_is_not_known_makes_no_link() {
    let links = made(&[
        "",
        r#""https://a.test/""#,
        r#"HYPERLINK("https://a.test/")&amp;"x""#,
        r#"IF(C30=7,"https://a.test/",HYPERLINK("https://b.test/"))"#,
        r##"HYPERLINK("#Nowhere!B2","go")"##,
        r#"HYPERLINK(OFFSET(B30,0,0),"go")"#,
        r#"HYPERLINK(D30,"go")"#,
        r#"HYPERLINK(C30,"go")"#,
        r#"HYPERLINK(E30,"go")"#,
        r#"HYPERLINK(1/0,"go")"#,
        r#"HYPERLINK(,"go")"#,
        "HYPERLINK()",
        r#"HYPERLINK("https://a.test/","go",1)"#,
        r#"HYPERLINK("https://a.test/""#,
    ]);
    assert_eq!(links, [const { None::<String> }; 14]);
}

#[test]
fn what_a_name_stands_for_can_be_an_address() {
    let names = r#"<definedName name="Site">"https://a.test/"</definedName><definedName name="Same">Site&amp;"x"</definedName>"#;
    let cells = [("A1", r#"HYPERLINK(Site&amp;"y","go")"#, "go"), ("A2", "HYPERLINK(same)", "go"), ("A3", "HYPERLINK(None)", "go")];
    let viewer = opened(&[(r#"name="S""#, worked_out(&cells, ""))], names, "");
    assert_eq!(["A1", "A2", "A3"].map(|cell| on_cell(&viewer, 0, cell)), [is("url:https://a.test/y"), is("url:https://a.test/x"), None]);
}

#[test]
fn cells_that_share_a_formula_lead_each_to_its_own_place() {
    let shared = r#"<f t="shared" si="3"/>"#;
    let sheet = worked_out(
        &[
            ("A1", r#"<f t="shared" ref="A1:A3" si="0">LEN(B1)</f>"#, "1"),
            ("A2", r#"<f t="shared" ref="A2:A5" si="3">HYPERLINK("https://a.test/"&amp;B2,"go")</f>"#, "go"),
            ("B2", "", "two"),
            ("A3", shared, "go"),
            ("B3", "", "three"),
            ("A4", r#"<f t="shared" si="0"/>"#, "1"),
            ("A5", r#"<f t="shared" si="9"/>"#, "1"),
        ],
        "",
    );
    let viewer = opened(&[(r#"name="S""#, sheet)], "", "");
    let links = ["A1", "A2", "A3", "A4", "A5"].map(|cell| on_cell(&viewer, 0, cell));
    assert_eq!(links, [None, is("url:https://a.test/two"), is("url:https://a.test/three"), None, None]);
}

#[test]
fn a_link_of_the_sheet_goes_before_one_that_a_formula_makes() {
    let formula = r#"HYPERLINK("https://made.test/","go")"#;
    let rest = r#"<mergeCells count="1"><mergeCell ref="A4:B5"/></mergeCells><hyperlinks><hyperlink ref="A1" r:id="web"/></hyperlinks>"#;
    let viewer = opened(&[(r#"name="S""#, worked_out(&[("A1", formula, "go"), ("A2", formula, "go"), ("A4", formula, "go")], rest))], "", "");
    assert_eq!([on_cell(&viewer, 0, "A1"), on_cell(&viewer, 0, "A2")], [is("url:https://a.test/?x=1&y=2"), is("url:https://made.test/")]);
    assert_eq!(on_cell(&viewer, 0, "B5"), is("url:https://made.test/"), "one cell to the reader");
    assert_eq!(on_paper(&viewer, 0, (9, 3 * ROW + 9)), is("url:https://made.test/"), "on paper too");
}

// ─── Places ──────────────────────────────────────────────────────────────────

/// A workbook with sheets of odd names, a hidden one, a chart sheet and names. Its sheet
/// `One`, the first, has a link to each of `places` in a cell of column A.
fn places(places: &[&str]) -> Viewer {
    let links: Vec<_> = (places.iter().zip(1..)).map(|(place, row)| (format!("A{row}"), format!(r#"location="{place}""#))).collect();
    let links: Vec<_> = links.iter().map(|(cell, rest)| (&**cell, &**rest)).collect();
    let empty = || sheet("", "");
    let sheets = [
        (r#"name="One""#, linked(&links)),
        (r#"name="My Sheet""#, empty()),
        (r#"name="Bob's &amp; Al""#, empty()),
        (r#"name="Secret" state="hidden""#, empty()),
        (r#"name="Chart""#, chart_sheet("")),
    ];
    let names = [
        ("Far", "", "'My Sheet'!$F$200:$G$201"),
        ("Near", "", "'My Sheet'!$A$1"),
        ("Near", r#"localSheetId="0""#, "One!$C$3"),
        ("Near", r#"localSheetId="1""#, "'My Sheet'!$D$4"),
        ("Other", "", "=Far"),
        ("Two", "", "One!$A$1:$A$2,One!$C$1"),
        ("_xlnm.Print_Area", r#"localSheetId="1""#, "'My Sheet'!$A$1:$H$30"),
        ("Rate", "", "0.19"),
        ("Moving", "", "OFFSET(One!$A$1,1,1)"),
        ("Lost", "", "#REF!"),
        ("Lost2", "", "One!#REF!"),
        ("Hidden", "", "Secret!$A$1"),
        ("Ring", "", "Ring2"),
        ("Ring2", "", "Ring"),
    ];
    let names: String = names.iter().map(|(name, of, text)| format!(r#"<definedName name="{name}" {of}>{text}</definedName>"#)).collect();
    opened(&sheets, &names, "")
}

fn assert_places(expected: &[(&str, Option<&str>)]) {
    let viewer = places(&expected.iter().map(|(place, _)| *place).collect::<Vec<_>>());
    for ((place, canonical), row) in expected.iter().zip(1..) {
        let canonical = canonical.map(|canonical| format!("anchor:{canonical}"));
        assert_eq!(on_cell(&viewer, 0, &format!("A{row}")), canonical, "{place}");
    }
}

#[test]
fn a_link_leads_to_cells_by_the_name_of_their_sheet() {
    assert_places(&[
        ("One!B7", Some("'One'!B7")),
        ("'My Sheet'!B7", Some("'My Sheet'!B7")),
        ("My Sheet!B7", Some("'My Sheet'!B7")),
        ("'my sheet'!b7", Some("'My Sheet'!B7")),
        ("#'My Sheet'!B7", Some("'My Sheet'!B7")),
        ("'My%20Sheet'!B7", Some("'My Sheet'!B7")),
        ("'Bob''s &amp; Al'!B7", Some("'Bob''s & Al'!B7")),
        ("C5", Some("'One'!C5")),
        ("'My Sheet'!$A$1:$B$2", Some("'My Sheet'!A1:B2")),
        ("'My Sheet'!B2:A1", Some("'My Sheet'!A1:B2")),
        ("One!B:C", Some("'One'!B1:C1048576")),
        ("One!3:4", Some("'One'!A3:XFD4")),
        ("One!ZZ900000", Some("'One'!ZZ900000")),
        ("Chart!A1", Some("'Chart'!")),
        ("Nowhere!A1", None),
        ("'My Sheet!A1", None),
        ("Secret!A1", None),
        ("[1]One!A1", None),
        ("One!XFE1", None),
        ("One!A1048577", None),
        ("One!", None),
        ("%", None),
    ]);
}

#[test]
fn a_link_leads_to_what_a_defined_name_stands_for() {
    assert_places(&[
        ("Far", Some("'My Sheet'!F200:G201")),
        ("far", Some("'My Sheet'!F200:G201")),
        ("Near", Some("'One'!C3")),
        ("'My Sheet'!Near", Some("'My Sheet'!D4")),
        ("'Bob''s &amp; Al'!Near", Some("'My Sheet'!A1")),
        ("Other", Some("'My Sheet'!F200:G201")),
        ("Two", Some("'One'!A1:A2")),
        ("'My Sheet'!Print_Area", Some("'My Sheet'!A1:H30")),
        ("Rate", None),
        ("Moving", None),
        ("Lost", None),
        ("Lost2", None),
        ("Hidden", None),
        ("Ring", None),
        ("Unheard", None),
    ]);
}

/// The place that a click went to is given to the host by its name.
#[test]
fn a_place_is_found_on_its_page_and_in_its_grid() {
    let viewer = places(&[]);
    let LoadedDoc::Sml(book) = &viewer.loaded else { panic!("a workbook") };
    let located = |name: &str| {
        let goal = book.place_of(0, name).expect("a place");
        book.locate(goal, &viewer.font_cache).expect("located")
    };
    let first_page = |sheet: &str| viewer.sml_pages.borrow().iter().position(|page| &*page.sheet_name == sheet).expect("a page");
    book.ensure_page(first_page("My Sheet"), &viewer.sml_pages);
    let headings = gutter_dims(&viewer.sml_pages.borrow()[first_page("My Sheet")]);
    let corner = |sheet: &str| viewer.sml_pages.borrow()[first_page(sheet)].on_paper.at;
    let at_corner = |sheet: &str| (first_page(sheet), corner(sheet).0, corner(sheet).1);
    let (left, top) = corner("My Sheet");
    let on_page = |col: i64, row: i64| (first_page("My Sheet"), left + headings.0 + (col * COL) as f64, top + headings.1 + (row * ROW) as f64);
    let cell = located("'My Sheet'!H30");
    assert_eq!(cell.on_page, on_page(7, 29));
    assert_eq!((cell.in_grid, cell.cell), (((7 * COL) as f64, (29 * ROW) as f64), Some(("H30".into(), "1".into(), "1".into()))));
    assert!(!cell.off_pages);
    let empty = located("'My Sheet'!C5:D9");
    assert_eq!(empty.on_page, on_page(2, 4), "nothing is written in it");
    assert_eq!(empty.cell, Some(("C5".into(), String::new(), String::new())));
    let far = located("'My Sheet'!A900000");
    assert_eq!((far.on_page, far.in_grid.1), (at_corner("My Sheet"), (899_999 * ROW) as f64), "no page has it");
    assert!(far.off_pages);
    let columns = located("'My Sheet'!B1:C1048576").goal.cells.expect("cells");
    assert_eq!((columns.min_row, columns.max_row, columns.max_col), (1, 30, 3), "as far as the sheet is written");
    let chart = located("'Chart'!");
    assert_eq!((chart.on_page, chart.goal.cells), (at_corner("Chart"), None));
    assert!(!chart.off_pages, "a chart sheet is on its page");
}

// ─── Shapes and pictures ─────────────────────────────────────────────────────

/// `<a:hlinkClick>` to `id` in the properties of the object `what`.
fn click_on(what: &str, id: &str) -> String {
    let (before, props) = what.split_once("<xdr:cNvPr ").expect("an object");
    let (own, after) = props.split_once("/>").expect("its properties");
    format!(r#"{before}<xdr:cNvPr {own}><a:hlinkClick r:id="{id}"/></xdr:cNvPr>{after}"#)
}

/// A rectangle with the link `id`, and with the fill `fill` if that is not empty.
fn with_link(id: &str, fill: &str) -> String {
    click_on(&shape(&format!("{RECT}{fill}"), ""), id)
}

const PICTURE: &str = r#"<xdr:pic><xdr:nvPicPr><xdr:cNvPr id="3" name="P"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rId1"/></xdr:blipFill><xdr:spPr/></xdr:pic>"#;

#[test]
fn a_shape_or_a_picture_has_its_own_link_and_covers_that_of_a_cell() {
    let web = is("url:https://a.test/?x=1&y=2");
    let cell = is("url:https://on.test/");
    let c3 = |anchors: String| on_cell(&drawn(&anchors), 0, "C3");
    let lies = |what: &str| between((1, 1), (5, 5), what);
    assert_eq!(c3(String::new()), cell);
    assert_eq!(c3(lies(&with_link("web", &solid(RED)))), web);
    assert_eq!(c3(lies(&with_link("web", ""))), web, "anywhere in it");
    assert_eq!(c3(lies(&click_on(PICTURE, "web"))), web);
    assert_eq!(c3(lies(&with_link("place", &solid(RED)))), is("anchor:'My Sheet'!B2"));
    assert_eq!(c3(lies(&rect(RED))), None, "it covers the cell");
    assert_eq!(c3(lies(PICTURE)), None, "it covers the cell");
    assert_eq!(c3(lies(&with_link("gone", &solid(RED)))), None, "a dead link covers it too");
    assert_eq!(c3(lies(&shape(RECT, ""))), cell, "one sees the cell through it");
    let hidden = with_link("web", &solid(RED)).replace(r#"name="S""#, r#"name="S" hidden="1""#);
    assert_eq!(c3(lies(&hidden)), cell);
}

#[test]
fn the_topmost_of_two_objects_counts() {
    let (web, mail) = (with_link("web", &solid(RED)), with_link("mail", &solid(RED)));
    let c3 = |anchors: [String; 2]| on_cell(&drawn(&anchors.concat()), 0, "C3");
    let lies = |what: &str| between((1, 1), (5, 5), what);
    assert_eq!(c3([lies(&web), lies(&mail)]), is("url:mailto:a@a.test"));
    assert_eq!(c3([lies(&web), lies(&rect(RED))]), None);
    assert_eq!(c3([lies(&web), lies(&shape(RECT, ""))]), is("url:https://a.test/?x=1&y=2"));
}

#[test]
fn a_member_of_a_group_has_its_own_link_or_that_of_the_group() {
    let member = |x: i64, id: Option<&str>| {
        let member = shape(&format!("<a:xfrm>{}</a:xfrm>{RECT}{}", emu_box(x, 0, 60, 60), solid(RED)), "");
        id.map_or(member.clone(), |id| click_on(&member, id))
    };
    let members = member(0, None) + &member(100, Some("mail"));
    let both = group((0, 0, 160, 60), 0, (0, 0, 160, 60), "", &members);
    let viewer = drawn(&at([10, 10, 160, 60], &click_on(&both, "web")));
    assert_eq!(at_px(&viewer, 0, (40, 40)), is("url:https://a.test/?x=1&y=2"));
    assert_eq!(at_px(&viewer, 0, (140, 40)), is("url:mailto:a@a.test"));
    assert_eq!(at_px(&viewer, 0, (90, 40)), is("url:https://on.test/"), "between them is the cell");
}

#[test]
fn a_turned_shape_is_clicked_where_it_shows() {
    let turned = shape(&format!(r#"<a:xfrm rot="1800000">{}</a:xfrm>{RECT}{}"#, emu_box(0, 0, 200, 20), solid(RED)), "");
    let viewer = drawn(&at([100, 200, 200, 20], &click_on(&turned, "web")));
    assert_eq!(at_px(&viewer, 0, (269, 250)), is("url:https://a.test/?x=1&y=2"), "it goes down to the right");
    assert_eq!(at_px(&viewer, 0, (290, 210)), is("url:https://on.test/"));
}

#[test]
fn words_in_a_shape_have_their_own_link() {
    let word = |props: &str, text: &str| format!("<a:r><a:rPr>{props}</a:rPr><a:t>{text}</a:t></a:r>");
    let text = word("", "MMMM") + &word(r#"<a:hlinkClick r:id="run"/>"#, "MMMM") + &word(r#"<a:hlinkClick r:id="none"/>"#, "MMMM");
    let holds = |link: Option<&str>| {
        let shape = shape(&format!("{RECT}{}", solid(RED)), &text_body(r#"lIns="0" tIns="0" wrap="none""#, "", &format!("<a:p>{text}</a:p>")));
        drawn(&at([0, 0, 400, 100], &link.map_or(shape.clone(), |id| click_on(&shape, id))))
    };
    // Each word is about sixty pixels wide.
    let along = |viewer: &Viewer| [30, 90, 150, 300].map(|x| at_px(viewer, 0, (x, 10)));
    let run = is("url:https://run.test/");
    assert_eq!(along(&holds(None)), [None, run.clone(), None, None]);
    let web = is("url:https://a.test/?x=1&y=2");
    assert_eq!(along(&holds(Some("web"))), [web.clone(), run, web.clone(), web], "it goes before that of the shape");
    assert_eq!(at_px(&holds(None), 0, (90, 60)), None, "below the words");
}

#[test]
fn a_shape_on_a_chart_sheet_has_its_link() {
    let drawn = at([0, 0, 300, 200], &with_link("place", &solid(RED)));
    let viewer = opened(&[(r#"name="My Sheet""#, sheet("", "")), (r#"name="Chart""#, chart_sheet(""))], "", &drawn);
    let link = is("anchor:'My Sheet'!B2");
    assert_eq!([at_px(&viewer, 1, (50, 50)), at_px(&viewer, 1, (400, 50))], [link.clone(), None]);
    let page = viewer.sml_pages.borrow().len() - 1;
    let room = viewer.sml_pages.borrow()[page].on_paper.setup.room;
    let on_page = |x: f64| viewer.link_under(page, None, (room.0 + x, room.1 + 50.0)).map(|link| link.to_string());
    assert_eq!([on_page(50.0), on_page(400.0)], [link, None]);
}
