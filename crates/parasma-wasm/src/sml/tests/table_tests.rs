//! Tables (§18.5.1.2) in a built-in style (Annex G) and in one of the workbook (§18.8.40):
//! which cells each element of the style is for, what it gives them, and what of a cell's own
//! goes before that. The built-in styles of pivot tables are here too.

use ooxml_sml::types::UnderlineStyle;

use crate::engine::border::{Edge, LineStyle};
use crate::engine::paint::VertAlign;
use crate::sml::fill::CellFill;
use crate::sml::grid::SheetPage;
use crate::sml::look::Part;
use crate::sml::table::{Element, TableStyle};
use crate::sml::table_styles::built_in;
use crate::sml::SmlRenderer;

use crate::sml::model::ColorCtx;

use super::color_ctx_tests::THEME1;
use super::look_tests::{views, Drawn, NS};
use super::rule_tests::{ground, PAPER, YELLOW};
use super::{build_xlsx, calibri_font_cache, CONTENT_TYPES, ROOT_RELS, WORKBOOK};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const ACCENT: &str = "#4472C4";
pub(super) const WHITE: &str = "#FFFFFF";
pub(super) const BLACK: &str = "#000000";
/// Accent 1 with a tint of 0.8, 0.6 and 0.4, as in Excel's palette.
pub(super) const PALE: &str = "#D9E1F2";
const SOFT: &str = "#B4C6E7";
pub(super) const LIGHT: &str = "#8EA9DB";
/// The size of a cell where the file names none.
const CELL: (f64, f64) = (61.0, 20.0);

/// The text of format 0 and of the Normal style has the theme's black. Format 1 has a yellow
/// fill, 2 the same black as a colour of its own, 3 bold text, 4 a thin red box, 5 text of
/// 14 points, and 6 a font that says it is not bold. 7 and 8 stand at the left with one and two
/// steps of an indent, 9 wraps its text from the top, 10 turns it by a quarter, and 11
/// wraps it in the middle. A rule can give a cell a yellow fill (0) or a thin red line below it
/// (1). `more` stands after them.
fn styles(more: &str) -> String {
    let font = |parts: &str| format!(r#"<font>{parts}<name val="Calibri"/></font>"#);
    let black = r#"<sz val="11"/><color theme="1"/>"#;
    let fonts: String = [black, r#"<sz val="11"/><color rgb="FF000000"/>"#, &format!("<b/>{black}"), r#"<sz val="14"/><color theme="1"/>"#, &format!(r#"<b val="0"/>{black}"#)]
        .map(font)
        .concat();
    let red = ["left", "right", "top", "bottom"].map(|side| format!(r#"<{side} style="thin"><color rgb="FFFF0000"/></{side}>"#)).concat();
    format!(
        r#"<styleSheet xmlns="{NS}"><fonts>{fonts}</fonts><fills><fill/><fill/><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills><borders><border/><border>{red}</border></borders><cellStyleXfs><xf fontId="0"/></cellStyleXfs><cellXfs><xf/><xf fillId="2"/><xf fontId="1"/><xf fontId="2"/><xf borderId="1"/><xf fontId="3"/><xf fontId="4"/><xf><alignment horizontal="left" indent="1"/></xf><xf><alignment horizontal="left" indent="2"/></xf><xf><alignment wrapText="1" vertical="top"/></xf><xf><alignment textRotation="90"/></xf><xf><alignment wrapText="1" horizontal="center"/></xf></cellXfs><dxfs><dxf><fill><patternFill><bgColor rgb="FFFFFF00"/></patternFill></fill></dxf><dxf><border><bottom style="thin"><color rgb="FFFF0000"/></bottom></border></dxf>{more}</styleSheet>"#
    )
}

pub(super) fn table(attributes: &str, style: &str) -> String {
    format!(r#"<table xmlns="{NS}" id="1" name="T" displayName="T" {attributes}><tableColumns count="1"><tableColumn id="1" name="a"/></tableColumns><tableStyleInfo {style}/></table>"#)
}

/// A workbook with one sheet. A part of `tables` that is empty is named and not there.
pub(super) fn open(sheet: &str, tables: &[&str]) -> SmlRenderer {
    open_with("</dxfs>", sheet, tables)
}

/// One whose [`styles`] have `more`.
fn open_with(more: &str, sheet: &str, tables: &[&str]) -> SmlRenderer {
    open_related(more, sheet, &tables.iter().map(|table| ("table", *table)).collect::<Vec<_>>())
}

/// The same with parts of any kind, `table` or `pivotTable`, that the sheet leads to. Those that
/// are the same are one part.
pub(super) fn open_related(more: &str, sheet: &str, related: &[(&str, &str)]) -> SmlRenderer {
    let rels = |all: &[(&str, String)]| {
        let all: String = (all.iter().zip(1..)).map(|((kind, target), n)| format!(r#"<Relationship Id="rId{n}" Type="{REL}/{kind}" Target="{target}"/>"#)).collect();
        format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#)
    };
    let book_rels = rels(&[("worksheet", "worksheets/sheet1.xml".into()), ("styles", "styles.xml".into()), ("theme", "theme/theme1.xml".into())]);
    let place = |part: &(&str, &str)| related.iter().position(|other| other == part).expect("it is one of them");
    let names: Vec<_> = related.iter().map(|part| (part.0, format!("../parts/part{:04}.xml", place(part)))).collect();
    let sheet_rels = rels(&names);
    let (styles, sheet) = (styles(more), format!(r#"<worksheet xmlns="{NS}">{sheet}</worksheet>"#));
    let names: Vec<_> = names.iter().map(|(_, name)| name.replace("..", "xl")).collect();
    let mut parts = vec![
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", &book_rels),
        ("xl/theme/theme1.xml", THEME1),
        ("xl/styles.xml", &styles),
        ("xl/worksheets/sheet1.xml", &sheet),
        ("xl/worksheets/_rels/sheet1.xml.rels", &sheet_rels),
    ];
    let there = related.iter().zip(&names).enumerate().filter(|(n, (part, _))| !part.1.is_empty() && place(part) == *n);
    parts.extend(there.map(|(_, (part, name))| (name.as_str(), part.1)));
    SmlRenderer::from_xlsx(build_xlsx(&parts)).map(super::as_on_screen).expect("from_xlsx")
}

/// A sheet that writes only two cells, with room between them for small tables. A page goes
/// from the one to the other.
pub(super) const FAR: &str = r#"<sheetData><row r="1"><c r="A1"/></row><row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#;

/// What shows in the middle of the edge above a cell, and of the one at its left.
pub(super) fn edges(view: &Drawn, column: u32, row: u32) -> [&str; 2] {
    let (x, y) = (f64::from(column - 1) * CELL.0, f64::from(row - 1) * CELL.1);
    [view.at(x + 30.0, y + 0.5), view.at(x + 0.5, y + 10.0)]
}

/// The elements of a style that are for tables, from the weakest on (§18.8.41).
const OF_TABLES: [Element; 13] = [
    Element::WholeTable, Element::FirstColumnStripe, Element::SecondColumnStripe, Element::FirstRowStripe, Element::SecondRowStripe,
    Element::LastColumn, Element::FirstColumn, Element::HeaderRow, Element::TotalRow,
    Element::FirstHeaderCell, Element::LastHeaderCell, Element::FirstTotalCell, Element::LastTotalCell,
];

/// For each of them, which cells of the first table of a page it is for.
fn covered(page: &SheetPage, rows: (u32, u32), cols: (u32, u32)) -> [Vec<String>; OF_TABLES.len()] {
    OF_TABLES.map(|element| {
        let cell = |row, col| if page.tables.spot(0, row, col)[element as usize].is_some() { '#' } else { '.' };
        (rows.0..=rows.1).map(|row| (cols.0..=cols.1).map(|col| cell(row, col)).collect()).collect()
    })
}

#[test]
fn each_element_of_a_style_is_for_its_own_cells() {
    let all = r#"name="TableStyleMedium2" showFirstColumn="1" showLastColumn="1" showRowStripes="1" showColumnStripes="1""#;
    let hidden = r#"<sheetData><row r="1"><c r="A1"/></row><row r="5" hidden="1"/><row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#;
    let r = open(hidden, &[&table(r#"ref="B2:F8" totalsRowCount="1""#, all)]);
    let page = &r.paginate_all(&calibri_font_cache())[0];
    // The fourth of its rows does not show, so the ones around it are in unlike stripes.
    let expected: [(&str, [&str; 7]); OF_TABLES.len()] = [
        ("whole table", ["#####"; 7]),
        ("first column stripe", [".....", "#.#.#", "#.#.#", "#.#.#", "#.#.#", "#.#.#", "....."]),
        ("second column stripe", [".....", ".#.#.", ".#.#.", ".#.#.", ".#.#.", ".#.#.", "....."]),
        ("first row stripe", [".....", "#####", ".....", "#####", "#####", ".....", "....."]),
        ("second row stripe", [".....", ".....", "#####", ".....", ".....", "#####", "....."]),
        ("last column", ["....#"; 7]),
        ("first column", ["#...."; 7]),
        ("header row", ["#####", ".....", ".....", ".....", ".....", ".....", "....."]),
        ("total row", [".....", ".....", ".....", ".....", ".....", ".....", "#####"]),
        ("first header cell", ["#....", ".....", ".....", ".....", ".....", ".....", "....."]),
        ("last header cell", ["....#", ".....", ".....", ".....", ".....", ".....", "....."]),
        ("first total cell", [".....", ".....", ".....", ".....", ".....", ".....", "#...."]),
        ("last total cell", [".....", ".....", ".....", ".....", ".....", ".....", "....#"]),
    ];
    for ((element, cells), covered) in expected.into_iter().zip(covered(page, (2, 8), (2, 6))) {
        assert_eq!(covered, cells, "{element}");
    }

    let [none, header, stripes] = [
        r#"name="TableStyleMedium2""#,
        r#"name="TableStyleMedium2" showRowStripes="0" showFirstColumn="false""#,
        r#"name="tablestylemedium2" showRowStripes="true""#,
    ]
    .map(|style| {
        let r = open(FAR, &[&table(r#"ref="B2:C4" headerRowCount="0""#, style)]);
        covered(&r.paginate_all(&calibri_font_cache())[0], (2, 4), (2, 3))
    });
    let empty = ["..", "..", ".."];
    assert_eq!(none[0], ["##", "##", "##"]);
    assert_eq!(none[1..], [empty; OF_TABLES.len() - 1], "all switched off, and no header row and no total row");
    assert_eq!(header, none);
    assert_eq!(stripes[3], ["##", "..", "##"], "the stripes begin in the first row");
}

/// What an element of a style gives: whether it is bold, its text, its fill, and its lines.
type Look<'a> = (bool, &'a str, &'a str, [Option<Edge>; 6]);

fn look_of<'a>(style: &'a TableStyle, element: Element) -> Option<Look<'a>> {
    let dxf = style.looks[element as usize].as_ref()?;
    let mut look: Look = (false, "", "", [const { None }; 6]);
    for part in &dxf.0 {
        match part {
            Part::Bold(on) => look.0 = *on,
            Part::Color(color) => look.1 = color,
            Part::Fill(Some(fill)) => match &**fill {
                CellFill::Solid(color) => look.2 = color,
                other => panic!("{other:?}"),
            },
            Part::Line(place, edge) => look.3[*place] = Some(edge.clone()),
            other => panic!("{other:?}"),
        }
    }
    Some(look)
}

fn edge(width_px: f64, color: &str, style: LineStyle) -> Option<Edge> {
    Some(Edge { width_px, color: color.into(), dash: None, style })
}

fn thin(color: &str) -> Option<Edge> {
    edge(1.0, color, LineStyle::Single)
}

/// How many built-in styles there are of each family.
fn there(family: &str, colors: &ColorCtx) -> Vec<u32> {
    (0..40).filter(|n| built_in(&format!("{family}{n}"), colors).is_some()).collect()
}

/// Four of the 60, as Annex G has them.
#[test]
fn the_built_in_styles_are_those_of_the_standard() {
    let r = open(FAR, &[]);
    let colors = r.color_ctx();
    let none = || [const { None }; 6];
    let looks = |style: &TableStyle, expected: [Option<Look>; 9], name: &str| {
        for (element, look) in OF_TABLES.into_iter().zip(expected) {
            assert_eq!(look_of(style, element), look, "{name}, {element:?}");
        }
        assert!(OF_TABLES[9..].iter().all(|element| look_of(style, *element).is_none()), "{name}, the corner cells");
    };
    let top = |line| [None, None, line, None, None, None];
    let bottom = |line| [None, None, None, line, None, None];
    let band = |fill| Some((false, "", fill, none()));

    let grey = "#D9D9D9";
    looks(
        &built_in("TableStyleLight1", colors).unwrap(),
        [
            Some((false, BLACK, "", [None, None, thin(BLACK), thin(BLACK), None, None])),
            band(grey),
            None,
            band(grey),
            None,
            Some((true, BLACK, "", none())),
            Some((true, BLACK, "", none())),
            Some((true, BLACK, "", bottom(thin(BLACK)))),
            Some((true, BLACK, "", top(thin(BLACK)))),
        ],
        "Light 1",
    );
    let line = || thin(LIGHT);
    looks(
        &built_in("TableStyleMedium2", colors).unwrap(),
        [
            Some((false, BLACK, "", [line(), line(), line(), line(), None, line()])),
            band(PALE),
            None,
            band(PALE),
            None,
            Some((true, BLACK, "", none())),
            Some((true, BLACK, "", none())),
            Some((true, WHITE, ACCENT, none())),
            Some((true, BLACK, "", top(edge(1.0, ACCENT, LineStyle::Double)))),
        ],
        "Medium 2",
    );
    let thick = || edge(3.0, WHITE, LineStyle::Single);
    looks(
        &built_in("TableStyleMedium9", colors).unwrap(),
        [
            Some((false, BLACK, PALE, [None, None, None, None, thin(WHITE), thin(WHITE)])),
            band(SOFT),
            None,
            band(SOFT),
            None,
            Some((true, WHITE, ACCENT, none())),
            Some((true, WHITE, ACCENT, none())),
            Some((true, WHITE, ACCENT, bottom(thick()))),
            Some((true, WHITE, ACCENT, top(thick()))),
        ],
        "Medium 9",
    );
    looks(
        &built_in("TableStyleDark9", colors).unwrap(),
        [
            band(PALE),
            band(SOFT),
            None,
            band(SOFT),
            None,
            Some((true, BLACK, "", none())),
            Some((true, BLACK, "", none())),
            Some((false, WHITE, "#ED7D31", none())),
            Some((true, BLACK, "", top(edge(1.0, BLACK, LineStyle::Double)))),
        ],
        "Dark 9",
    );

    let names = [("Light", 21), ("Medium", 28), ("Dark", 11)];
    for (family, count) in names {
        assert_eq!(there(&format!("TableStyle{family}"), colors), (1..=count).collect::<Vec<_>>(), "{family}");
    }
    assert_eq!(built_in("tableSTYLEmedium9", colors), built_in("TableStyleMedium9", colors));
    for name in ["", "9", "TableStyle", "TableStyleMedium", "TableStyleMedium09", "TableStyleMedium+9", "TableStyleMedium9 ", "TableStyleMédium9"] {
        assert_eq!(built_in(name, colors), None, "{name}");
    }
}

/// Four of the 84 of pivot tables: the usual one, and those that the standard's file has unlike
/// their neighbours.
#[test]
fn the_built_in_styles_of_pivot_tables_are_those_of_the_standard() {
    use Element::*;
    let r = open(FAR, &[]);
    let colors = r.color_ctx();
    let say = |name: &str, element: Element| {
        let style = built_in(name, colors).expect(name);
        let Some((bold, text, fill, lines)) = look_of(&style, element) else { return String::new() };
        let mut said = vec![(if bold { "bold" } else { "" }).into(), text.into(), if fill.is_empty() { String::new() } else { format!("on {fill}") }];
        for (side, line) in ["left", "right", "top", "bottom", "down", "across"].iter().zip(lines) {
            said.extend(line.map(|line| format!("{side} {} {}", line.width_px, line.color)));
        }
        said.retain(|word| !word.is_empty());
        said.join(", ")
    };
    let cases = [
        ("PivotStyleLight16", WholeTable, ""),
        ("PivotStyleLight16", PageFieldLabels, "on #D9E1F2, bottom 1 #8EA9DB"),
        ("PivotStyleLight16", PageFieldValues, "on #D9E1F2, bottom 1 #8EA9DB"),
        ("PivotStyleLight16", FirstColumnStripe, "on #D9D9D9, left 1 #BFBFBF, right 1 #BFBFBF"),
        ("PivotStyleLight16", FirstRowStripe, "on #D9D9D9"),
        ("PivotStyleLight16", HeaderRow, "bold, #000000, on #D9E1F2, bottom 1 #8EA9DB"),
        ("PivotStyleLight16", FirstSubtotalColumn, "on #D9D9D9"),
        ("PivotStyleLight16", FirstSubtotalRow, "bold, #000000, top 1 #4472C4, bottom 1 #4472C4"),
        ("PivotStyleLight16", SecondSubtotalRow, "bold, #000000"),
        ("PivotStyleLight16", FirstRowSubheading, "bold, #000000, bottom 1 #8EA9DB"),
        ("PivotStyleLight16", GrandTotalColumn, ""),
        ("PivotStyleLight16", TotalRow, "bold, #000000, on #D9E1F2, top 1 #8EA9DB"),
        // The second and the first of six that are else alike but for the accent.
        ("PivotStyleLight3", SecondSubtotalRow, "bold, #ED7D31"),
        ("PivotStyleLight2", SecondSubtotalRow, "#4472C4"),
        ("PivotStyleMedium9", HeaderRow, "bold, #FFFFFF, on #4472C4, top 2 #305496"),
        ("PivotStyleMedium9", FirstSubtotalColumn, "bold, #000000, left 2 #B4C6E7, right 2 #B4C6E7, top 2 #B4C6E7, bottom 2 #B4C6E7"),
        // A single line of it is in an accent.
        ("PivotStyleDark15", WholeTable, "#D9D9D9, on #8C8C8C"),
        ("PivotStyleDark15", FirstColumnSubheading, "bottom 1 #A6A6A6"),
        ("PivotStyleDark15", FirstRowSubheading, "bold, #FFFFFF, on #808080, bottom 1 #D9E1F2"),
    ];
    for (name, element, expected) in cases {
        assert_eq!(say(name, element), expected, "{name}, {element:?}");
    }
    for family in ["PivotStyleLight", "PivotStyleMedium", "PivotStyleDark"] {
        assert_eq!(there(family, colors), (1..=28).collect::<Vec<_>>(), "{family}");
    }
}

/// As Excel for Mac has it: the elements that both kinds of tables have.
#[test]
fn a_table_can_have_a_style_of_pivot_tables() {
    let r = open(FAR, &[&table(r#"ref="B2:D6" totalsRowCount="1""#, r#"name="PivotStyleLight16" showFirstColumn="1" showRowStripes="1""#)]);
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!([1, 2, 3, 4, 5, 6, 7].map(|row| ground(&view, 3, row)), [PAPER, PALE, "#D9D9D9", PAPER, "#D9D9D9", PALE, PAPER]);
        assert_eq!([3, 6].map(|row| edges(&view, 3, row)[0]), [LIGHT; 2], "below the header and above the total row");
    }
}

#[test]
fn a_table_shows_its_style_on_the_grid_and_on_paper() {
    // Only the cells of its fourth row are written.
    let sheet = r#"<sheetData><row r="1"><c r="A1"/></row><row r="5"><c r="B5"/><c r="C5"/><c r="D5"/></row><row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#;
    let style = r#"name="TableStyleMedium9" showLastColumn="1" showRowStripes="1""#;
    let r = open(sheet, &[&table(r#"ref="B2:D6" totalsRowCount="1""#, style)]);
    for view in views(&r, &calibri_font_cache()) {
        let rows = [1, 2, 3, 4, 5, 6, 7].map(|row| [1, 2, 3, 4, 5].map(|column| ground(&view, column, row)));
        assert_eq!(
            rows,
            [
                [PAPER; 5],
                [PAPER, ACCENT, ACCENT, ACCENT, PAPER],
                [PAPER, SOFT, SOFT, ACCENT, PAPER],
                [PAPER, PALE, PALE, ACCENT, PAPER],
                [PAPER, SOFT, SOFT, ACCENT, PAPER],
                [PAPER, ACCENT, ACCENT, ACCENT, PAPER],
                [PAPER; 5],
            ]
        );
        assert_eq!(edges(&view, 3, 4), [WHITE; 2], "between two rows and two columns");
        assert_eq!(edges(&view, 3, 5), [WHITE; 2], "also of written cells");
        assert_eq!(view.at(150.0, 41.5), WHITE, "a thick line below the header");
        assert_eq!(view.at(150.0, 61.5), PALE, "a thin one between rows");
    }
}

#[test]
fn a_part_of_the_cell_s_own_goes_before_that_of_the_table() {
    let cells = |row: u32| {
        let cell = |(style, col): (usize, char)| format!(r#"<c r="{col}{row}" s="{style}"><v>{style}</v></c>"#);
        format!(r#"<row r="{row}">{}</row>"#, ('A'..='G').enumerate().map(cell).collect::<String>())
    };
    let r = open(
        &format!("<sheetData>{}{}</sheetData>", cells(1), cells(2)),
        &[&table(r#"ref="A1:G3""#, r#"name="TableStyleMedium2" showRowStripes="1""#)],
    );
    let look = |page: &SheetPage, at: &str| {
        let look = &page.cells.iter().find(|cell| cell.ref_a1 == at).expect(at).look;
        let fill = match look.fill.as_deref() {
            Some(CellFill::Solid(color)) => color.clone(),
            other => panic!("{other:?}"),
        };
        (look.font.bold, look.font.color.clone(), fill)
    };
    let page = &r.paginate_all(&calibri_font_cache())[0];
    let (bold, plain) = (true, false);
    let expected = [
        ("A1", (bold, WHITE, ACCENT), "a plain cell of the header"),
        ("B1", (bold, WHITE, YELLOW), "its own fill"),
        ("C1", (bold, BLACK, ACCENT), "its own colour, though it is the same black"),
        ("D1", (bold, WHITE, ACCENT), "its own bold text"),
        ("E1", (bold, WHITE, ACCENT), "its own border"),
        ("F1", (bold, WHITE, ACCENT), "a size of its own"),
        ("G1", (bold, WHITE, ACCENT), "to say that it is not bold says nothing"),
        ("A2", (plain, BLACK, PALE), "a plain cell of a stripe"),
        ("D2", (bold, BLACK, PALE), "bold text where the table has none"),
    ];
    for (at, (bold, color, fill), what) in expected {
        assert_eq!(look(page, at), (bold, color.into(), fill.into()), "{at}: {what}");
    }
    let sizes = ["A1", "F1"].map(|at| page.cells.iter().find(|cell| cell.ref_a1 == at).expect(at).look.font.face.size_pt);
    assert_eq!(sizes, [11.0, 14.0]);
}

/// The end of a style sheet whose differential formats from 2 on are `dxfs`, with a table
/// style for each of `styles`: its attributes, and the type and the other attributes of each
/// of its elements.
fn custom(dxfs: &[String], styles: &[(&str, &[(&str, &str)])]) -> String {
    let element = |(kind, more): &(&str, &str)| format!(r#"<tableStyleElement type="{kind}" {more}/>"#);
    let style = |(attributes, elements): &(&str, &[(&str, &str)])| {
        format!("<tableStyle {attributes}>{}</tableStyle>", elements.iter().map(element).collect::<String>())
    };
    let dxfs: String = dxfs.iter().map(|dxf| format!("<dxf>{dxf}</dxf>")).collect();
    format!("{dxfs}</dxfs><tableStyles>{}</tableStyles>", styles.iter().map(style).collect::<String>())
}

/// Format 2 + n fills a cell with the colour n.
fn fills() -> Vec<String> {
    (0..13).map(|n| format!(r#"<fill><patternFill><bgColor rgb="FF0000{n:02X}"/></patternFill></fill>"#)).collect()
}

/// The [`fills`] that show in the first cells of each row, a letter for each colour.
fn letters(view: &Drawn, rows: u32, columns: u32) -> Vec<String> {
    let letter = |column, row| match ground(view, column, row).strip_prefix("#0000") {
        Some(n) => char::from(b'a' + u8::from_str_radix(n, 16).expect("a colour")),
        None => '.',
    };
    (1..=rows).map(|row| (1..=columns).map(|column| letter(column, row)).collect()).collect()
}

const ALL_ON: &str = r#"showFirstColumn="1" showLastColumn="1" showRowStripes="1" showColumnStripes="1""#;

/// As Excel for Mac has it: the corner cells go over the header and the total row, those over
/// the first and the last column, and rows over columns.
#[test]
fn a_style_of_the_workbook_shows_all_its_elements() {
    let kinds = [
        "wholeTable", "firstColumnStripe", "secondColumnStripe", "firstRowStripe", "secondRowStripe", "lastColumn", "firstColumn",
        "headerRow", "totalRow", "firstHeaderCell", "lastHeaderCell", "firstTotalCell", "lastTotalCell",
    ];
    let named: Vec<_> = (2..15).map(|n| format!(r#"dxfId="{n}""#)).collect();
    let all: Vec<(&str, &str)> = kinds.into_iter().zip(named.iter().map(String::as_str)).collect();
    let but = |without: &[usize]| all.iter().enumerate().filter(|(n, _)| !without.contains(n)).map(|(_, &element)| element).collect::<Vec<_>>();
    let (no_rows, reversed) = (but(&[3, 4]), all.iter().rev().copied().collect::<Vec<_>>());
    let more = custom(&fills(), &[(r#"name="All""#, &all), (r#"name="No rows""#, &no_rows), (r#"name="Reversed""#, &reversed)]);
    let at = r#"ref="A1:E6" totalsRowCount="1""#;
    let cases = [
        (format!(r#"name="All" {ALL_ON}"#), ["jhhhk", "gdddf", "geeef", "gdddf", "geeef", "liiim"]),
        (format!(r#"name="Reversed" {ALL_ON}"#), ["jhhhk", "gdddf", "geeef", "gdddf", "geeef", "liiim"]),
        (format!(r#"name="No rows" {ALL_ON}"#), ["jhhhk", "gcbcf", "gcbcf", "gcbcf", "gcbcf", "liiim"]),
        (r#"name="All" showFirstColumn="1""#.into(), ["jhhhh", "gaaaa", "gaaaa", "gaaaa", "gaaaa", "liiii"]),
        (r#"name="All" showLastColumn="1""#.into(), ["hhhhk", "aaaaf", "aaaaf", "aaaaf", "aaaaf", "iiiim"]),
        (r#"name="All""#.into(), ["hhhhh", "aaaaa", "aaaaa", "aaaaa", "aaaaa", "iiiii"]),
    ];
    for (style, expected) in cases {
        for view in views(&open_with(&more, FAR, &[&table(at, &style)]), &calibri_font_cache()) {
            assert_eq!(letters(&view, 6, 5), expected, "{style}");
        }
    }
}

/// As in Excel for Mac, but for the sizes that no program writes. A stripe has as many rows
/// that show as it says, also where nothing says how it looks.
#[test]
fn stripes_are_as_wide_as_the_style_says() {
    let of = |name: &'static str, first: &'static str, second: &'static str| (name, first, second);
    let cases = [
        of("firstRowStripe secondRowStripe", r#"size="2" dxfId="2""#, r#"dxfId="3""#),
        of("firstRowStripe secondRowStripe", r#"size="1" dxfId="2""#, r#"size="3" dxfId="3""#),
        of("firstRowStripe secondRowStripe", r#"size="2" dxfId="2""#, r#"size="2" dxfId="99""#),
        of("firstRowStripe secondRowStripe", r#"size="0" dxfId="2""#, r#"size="4294967295""#),
        of("firstColumnStripe secondColumnStripe", r#"size="2" dxfId="2""#, r#"size="1" dxfId="3""#),
        of("firstColumnStripe secondColumnStripe", r#"size="4294967295" dxfId="2""#, r#"size="4294967295" dxfId="3""#),
    ];
    let expected = [
        ["....", "aaaa", "aaaa", "....", "bbbb", "aaaa", "aaaa", "bbbb"],
        ["....", "aaaa", "bbbb", "....", "bbbb", "bbbb", "aaaa", "bbbb"],
        ["....", "aaaa", "aaaa", "....", "....", "....", "aaaa", "aaaa"],
        ["....", "aaaa", "....", "....", "....", "....", "....", "...."],
        ["....", "aaba", "aaba", "....", "aaba", "aaba", "aaba", "aaba"],
        ["....", "aaaa", "aaaa", "....", "aaaa", "aaaa", "aaaa", "aaaa"],
    ];
    let sheet = r#"<sheetData><row r="1"><c r="A1"/></row><row r="4" hidden="1"/><row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#;
    for ((kinds, first, second), expected) in cases.into_iter().zip(expected) {
        let kinds = kinds.split_once(' ').expect("two");
        let more = custom(&fills(), &[(r#"name="Bands""#, &[(kinds.0, first), (kinds.1, second)])]);
        let style = r#"name="Bands" showRowStripes="1" showColumnStripes="1""#;
        let page = &open_with(&more, sheet, &[&table(r#"ref="A1:D8""#, style)]).paginate_all(&calibri_font_cache())[0];
        let mut looks = crate::sml::look::Looks::new(&page.formats, &page.tables, &page.rules);
        let mut letter = |row, col| match looks.of(0, Some(0), &[], (row, col)).fill.as_deref() {
            Some(CellFill::Solid(color)) => char::from(b'a' + color.as_bytes()[6] - b'0'),
            _ => '.',
        };
        for (row, expected) in (1..).zip(expected).filter(|(row, _)| *row != 4) {
            assert_eq!((1..=4).map(|col| letter(row, col)).collect::<String>(), expected, "row {row}: {kinds:?} {first} {second}");
        }
    }
}

/// As Excel for Mac finds a style: without case, one of the workbook before a built-in one,
/// and whatever the list that it is for.
#[test]
fn a_table_finds_its_style_by_its_name() {
    let red: &[_] = &[("wholeTable", r#"dxfId="2""#)];
    let more = custom(
        &fills(),
        &[
            (r#"name="Mine &amp; Öffis""#, red),
            (r#"name="mine &amp; öffis""#, &[("wholeTable", r#"dxfId="3""#)]),
            (r#"name="TableStyleMedium2""#, &[("wholeTable", r#"dxfId="4""#)]),
            (r#"name="TableStyleMedium9""#, &[]),
            (r#"name="Of pivots" pivot="1" table="0""#, &[("wholeTable", r#"dxfId="5""#), ("pageFieldValues", r#"dxfId="6""#), ("blankRow", r#"dxfId="6""#)]),
            (r#"name="No format""#, &[("wholeTable", r#"dxfId="77""#), ("headerRow", "")]),
            (r#"name="Twice""#, &[("headerRow", r#"dxfId="7""#), ("headerRow", r#"dxfId="8""#)]),
        ],
    );
    let cases = [
        ("MINE &#38; ÖFFIS", "#000000"),
        ("tableStyleMEDIUM2", "#000002"),
        ("TableStyleMedium9", ACCENT),
        ("tableStyleMedium3", "#ED7D31"),
        ("of pivots", "#000003"),
        ("No format", PAPER),
        ("Twice", "#000006"),
        ("Mine", PAPER),
        ("PivotStyleLight16", PALE),
    ];
    for (name, expected) in cases {
        for view in views(&open_with(&more, FAR, &[&table(r#"ref="B2:C4""#, &format!(r#"name="{name}""#))]), &calibri_font_cache()) {
            assert_eq!(ground(&view, 2, 2), expected, "{name}");
        }
    }
}

/// The colour, bold text and the fill were seen in Excel for Mac, the others are as those.
#[test]
fn a_style_of_the_workbook_can_change_every_part_that_is_not_the_cell_s_own() {
    let all = r#"<font><b/><i/><strike/><u val="double"/><vertAlign val="superscript"/><sz val="20"/><color rgb="FF0070C0"/><name val="Arial"/></font><numFmt numFmtId="200" formatCode="0.00"/>"#;
    let more = custom(&[all.into()], &[(r#"name="Look""#, &[("wholeTable", r#"dxfId="2""#)])]);
    let sheet = r#"<sheetData><row r="1"><c r="A1"><v>7</v></c><c r="B1" s="5"><v>7</v></c><c r="C1" s="3"><v>7</v></c></row></sheetData>"#;
    let page = &open_with(&more, sheet, &[&table(r#"ref="A1:C2""#, r#"name="Look""#)]).paginate_all(&calibri_font_cache())[0];
    let looks: Vec<_> = page.cells.iter().map(|cell| (&cell.text, &*cell.look.font)).collect();
    assert_eq!(looks.len(), 3);
    for (text, font) in &looks {
        assert_eq!(text.get(), "7.00");
        assert!(font.bold && font.italic && font.strikethrough, "{font:?}");
        assert_eq!((font.underline, font.vert_align), (UnderlineStyle::Double, VertAlign::Superscript));
        assert_eq!((font.color.as_str(), font.face.family.as_str()), ("#0070C0", "Arial"));
    }
    assert_eq!([0, 1, 2].map(|n| looks[n].1.face.size_pt), [20.0, 14.0, 20.0], "14 points of its own");
}

#[test]
fn the_lines_of_a_style_of_the_workbook_go_around_and_between_its_cells() {
    let line = |side: &str, color: &str| format!(r#"<{side} style="thin"><color rgb="FF{color}"/></{side}>"#);
    let whole = [("left", "0000AA"), ("right", "0000BB"), ("top", "0000CC"), ("bottom", "0000DD"), ("vertical", "0000EE"), ("horizontal", "0000FF")];
    let whole: String = whole.iter().map(|(side, color)| line(side, color)).collect();
    let band = line("top", "AA0000") + &line("bottom", "BB0000") + &line("horizontal", "CC0000");
    let dxfs = [whole, band].map(|lines| format!("<border>{lines}</border>"));
    let more = custom(&dxfs, &[(r#"name="Lines""#, &[("wholeTable", r#"dxfId="2""#), ("secondRowStripe", r#"size="2" dxfId="3""#)])]);
    let r = open_with(&more, FAR, &[&table(r#"ref="B2:C6" headerRowCount="0""#, r#"name="Lines" showRowStripes="1""#)]);
    for view in views(&r, &calibri_font_cache()) {
        let above = [2, 3, 4, 5, 6, 7].map(|row| edges(&view, 2, row)[0]);
        assert_eq!(above, ["#0000CC", "#AA0000", "#CC0000", "#0000FF", "#AA0000", "#BB0000"], "stripes of two rows from the second and from the last on");
        assert_eq!([2, 3, 4].map(|column| edges(&view, column, 2)[1]), ["#0000AA", "#0000EE", "#0000BB"]);
    }
}

#[test]
fn the_lines_of_a_table_show_where_no_cell_has_a_border() {
    let red = "#FF0000";
    let sheet = r#"<sheetData><row r="1"><c r="A1"/></row><row r="4"><c r="C4" s="4"/></row><row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#;
    let r = open(sheet, &[&table(r#"ref="B2:D6" totalsRowCount="1""#, r#"name="TableStyleMedium2""#)]);
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!(edges(&view, 2, 2), [LIGHT; 2], "around the table");
        assert_eq!(edges(&view, 5, 5)[1], LIGHT, "at its right, drawn by the cell in it");
        assert_eq!(edges(&view, 2, 7)[0], LIGHT, "and below it");
        assert_eq!(edges(&view, 2, 4)[0], LIGHT, "between two rows");
        assert_ne!(edges(&view, 3, 3)[1], LIGHT, "this style has none between columns");
        assert_eq!(edges(&view, 3, 4), [red; 2], "a cell's own box, whatever the table has there");
        assert_eq!(edges(&view, 3, 5)[0], red, "also at its foot, where the cell below has the table's line");
        let double: Vec<_> = [-1.0, 0.0, 1.0].map(|y| view.at(90.0, 100.5 + y)).into();
        assert_eq!(double.iter().filter(|&&color| color == ACCENT).count(), 2, "two lines above the total row: {double:?}");
    }
}

#[test]
fn a_sheet_can_have_several_tables() {
    let green = "#70AD47";
    let [first, second, over] = [("B2:C4", 2), ("E2:F4", 7), ("C4:D6", 3)]
        .map(|(cells, number)| table(&format!(r#"ref="{cells}""#), &format!(r#"name="TableStyleMedium{number}""#)));
    // Many times, as the relationships have no order.
    for view in (0..20).flat_map(|_| views(&open(FAR, &[&first, &second, &over]), &calibri_font_cache())) {
        assert_eq!([1, 2, 3, 4, 5, 6, 7].map(|column| ground(&view, column, 2)), [PAPER, ACCENT, ACCENT, PAPER, green, green, PAPER]);
        assert_eq!(ground(&view, 4, 4), PAPER, "one that shares a cell with the first does not show");
    }
}

#[test]
fn a_part_that_does_not_give_a_table_changes_nothing() {
    let good = r#"name="TableStyleMedium2""#;
    let cells = r#"ref="B2:C4""#;
    let whole = table(cells, good);
    let cases = [
        ("no part", String::new()),
        ("half a part", whole[..whole.len() - 30].into()),
        ("no XML", "\u{0}\u{1}<<table ref=".into()),
        ("no range", table("", good)),
        ("a range that is none", table(r#"ref="B2:C""#, good)),
        ("a range past the sheet", table(r#"ref="XFE1:XFF2""#, good)),
        ("no name", table(cells, r#"showRowStripes="1""#)),
        ("an unknown name", table(cells, r#"name="TableStyleMedium29""#)),
        ("no style", whole.replace("tableStyleInfo", "other")),
    ];
    for (what, part) in cases {
        let r = open(FAR, &[&part]);
        assert!(r.warnings().is_empty(), "{what}");
        for view in views(&r, &calibri_font_cache()) {
            assert_eq!([ground(&view, 2, 2), ground(&view, 3, 2)], [PAPER; 2], "{what}");
        }
    }
    // A table that says it has more header rows and total rows than rows.
    let r = open(FAR, &[&table(r#"ref="B2:C4" headerRowCount="4294967295" totalsRowCount="7""#, good)]);
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!([1, 2, 3, 4, 5].map(|row| ground(&view, 2, row)), [PAPER, ACCENT, ACCENT, ACCENT, PAPER]);
    }
}

/// Declared: Excel merges no cells in a table, so a file with both is not one of Excel's.
#[test]
fn a_merged_region_in_a_table_has_the_look_of_its_first_cell_and_no_line_of_the_table() {
    let sheet = r#"<sheetData><row r="1"><c r="A1"/></row><row r="14"><c r="I14"><v>1</v></c></row></sheetData><mergeCells><mergeCell ref="B2:C3"/></mergeCells>"#;
    let r = open(sheet, &[&table(r#"ref="B2:D6""#, r#"name="TableStyleMedium2""#)]);
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!([ground(&view, 2, 2), ground(&view, 3, 3), ground(&view, 4, 2)], [ACCENT; 3]);
        assert_eq!(ground(&view, 4, 3), PAPER);
        assert_ne!(edges(&view, 2, 2)[1], LIGHT);
    }
}

/// As Excel for Mac has it, the line aside: a rule goes over the table, part by part. One that
/// cannot be known to be met leaves the table's look.
#[test]
fn a_rule_goes_over_the_table() {
    let rules = ["0", "1"].map(|dxf| {
        format!(r#"<conditionalFormatting sqref="B2:C3"><cfRule type="notContainsErrors" dxfId="{dxf}" priority="1"/></conditionalFormatting>"#)
    });
    let sheet = r#"<sheetData><row r="1"><c r="A1"/></row><row r="2"><c r="B2" t="str"><v>head</v></c></row><row r="3"><c r="C3"><f>B2</f></c></row><row r="14"><c r="I14"><v>1</v></c></row></sheetData>"#;
    let r = open(&format!("{sheet}{}", rules.concat()), &[&table(r#"ref="B2:D5""#, r#"name="TableStyleMedium2" showRowStripes="1""#)]);
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!([2, 3, 4].map(|column| ground(&view, column, 2)), [YELLOW, YELLOW, ACCENT], "written or not");
        let head = view.texts.iter().find(|text| text.text == "head").expect("the header");
        assert!(head.color == WHITE && head.font.contains("bold"), "the rest is the table's: {head:?}");
        assert_eq!([2, 3, 4].map(|column| edges(&view, column, 3)[0]), ["#FF0000", "#FF0000", LIGHT], "above row 3");
        assert_eq!([2, 3, 4].map(|column| ground(&view, column, 3)), [YELLOW, PALE, PALE], "a formula without a result in C3");
        assert_eq!([2, 3, 4].map(|column| edges(&view, column, 4)[0]), ["#FF0000", LIGHT, LIGHT], "above row 4");
    }
}

#[test]
fn a_table_over_all_rows_of_a_sheet_costs_no_more_than_its_view() {
    let fc = calibri_font_cache();
    let r = open(FAR, &[&table(r#"ref="A1:XFD1048576" totalsRowCount="1""#, r#"name="TableStyleMedium2" showRowStripes="1""#)]);
    assert_eq!(r.paginate_all(&fc).len(), 1, "it makes no pages");
    for (first, last) in [(1, 50), (700_001, 700_050), (1_048_527, 1_048_576)] {
        let page = r.window_page(0, &fc, first, last, 1200.0).expect("a window");
        assert!(page.blanks.len() <= 5, "around the two cells: {:?}", page.blanks);
    }
    let page = r.window_page(0, &fc, 1_048_570, 1_048_576, 1200.0).expect("a window");
    let mut looks = crate::sml::look::Looks::new(&page.formats, &page.tables, &page.rules);
    let mut found = Vec::new();
    page.blanks[0].stretches(&page, 0..5, 0..7, &mut looks, &mut found);
    let filled: Vec<_> = found.iter().filter(|(cols, ..)| cols.start == 0).map(|(.., look)| look.fill.is_some()).collect();
    assert_eq!(filled, [true, false, true, false, true, false, false], "stripes from the second row on, and no total row in one");
    assert!(found.last().expect("the total row").2.font.bold);
}
