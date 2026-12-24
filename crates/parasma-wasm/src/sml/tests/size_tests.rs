//! A small workbook must stay small: what a file names many times is kept
//! once, and what it only claims to have is not laid out.
//!
//! The cases are small on purpose (a string of 100,000 characters and 200
//! cells), so that a copy for each cell shows in a test, and even then takes
//! less than 100 MB.

use std::rc::Rc;

use crate::engine::displaylist::DrawCmd;
use crate::engine::numfmt::MAX_CELL_CHARS;
use crate::engine::opc::OpcPackage;
use crate::sml::model::{CellText, ColorCtx};
use crate::sml::select::{CellRange, MAX_COPY_BYTES, MAX_COPY_CELLS, MAX_COPY_ROWS};
use crate::sml::{drawings, grid, index_sheets, CellSearch, SmlRenderer};
use crate::SearchOpts;

use super::pane_tests::paint_ops;
use super::{build_xlsx, calibri_font_cache, sst, xlsx_with, CONTENT_TYPES, ROOT_RELS, STYLES, WORKBOOK, WORKBOOK_RELS};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const ANY_CASE: SearchOpts = SearchOpts { case_sensitive: false, whole_word: false, workbook: false };

/// A sheet of `rows` by `cols` cells, each `cell` with `@` for its address, and
/// `tail` after them.
fn sheet(rows: u32, cols: u32, cell: &str, tail: &str) -> String {
    let row = |r: u32| -> String {
        let cells: String =
            (1..=cols).map(|c| cell.replace('@', &format!("{}{r}", grid::col_letters(c)))).collect();
        format!(r#"<row r="{r}">{cells}</row>"#)
    };
    let data: String = (1..=rows).map(row).collect();
    format!(r#"<worksheet xmlns="{NS}"><sheetData>{data}</sheetData>{tail}</worksheet>"#)
}

fn open(bytes: Vec<u8>) -> SmlRenderer {
    SmlRenderer::from_xlsx(bytes).expect("from_xlsx")
}

/// `rows` by `cols` cells that all name one string of 100,000 characters.
fn repeated_string(rows: u32, cols: u32) -> SmlRenderer {
    let long = "lorem ipsum ".chars().cycle().take(100_000).collect::<String>();
    open(xlsx_with(&sheet(rows, cols, r#"<c r="@" t="s"><v>0</v></c>"#, ""), &sst(&[&long])))
}

fn plain(text: &CellText) -> &Rc<str> {
    match text {
        CellText::Plain(text) => text,
        formatted => panic!("a number format took part: {formatted:?}"),
    }
}

#[test]
fn cells_share_the_string_they_name() {
    let fc = calibri_font_cache();
    let r = repeated_string(100, 1);
    let shared = &r.shared_strings[0];
    assert_eq!(shared.chars().count(), MAX_CELL_CHARS, "no more than a cell of Excel holds");

    let chunk = r.chunk(0, 0).expect("chunk");
    let in_model = chunk.iter().flat_map(|row| &row.cells).map(|c| (&c.text, &c.raw));
    let window = r.window_page(0, &fc, 1, 100, 0.0).expect("window");
    let in_window = window.cells.iter().map(|c| (&c.text, &c.raw));
    let pages = r.paginate_all(&fc);
    let on_pages = pages.iter().flat_map(|p| &p.cells).map(|c| (&c.text, &c.raw));

    let all: Vec<_> = in_model.chain(in_window).chain(on_pages).collect();
    assert_eq!(all.len(), 300);
    assert!(all.iter().all(|(text, raw)| Rc::ptr_eq(plain(text), shared) && Rc::ptr_eq(raw, shared)));

    let (_, raw, shown) = r.grid_cell_at(0, 50.0, 30.0, 0.0, 0.0, &fc).expect("a cell");
    assert_eq!((raw.len(), shown.len()), (MAX_CELL_CHARS, MAX_CELL_CHARS), "the formula bar has the same");
}

#[test]
fn a_text_ends_between_two_characters() {
    let long = "é".repeat(MAX_CELL_CHARS + 5);
    let cells = format!(
        r#"<row r="1"><c r="A1" t="inlineStr"><is><t>{long}</t></is></c><c r="B1" t="str"><v>{long}</v></c><c r="C1" t="s"><v>0</v></c></row>"#
    );
    let xml = format!(r#"<worksheet xmlns="{NS}"><sheetData>{cells}</sheetData></worksheet>"#);
    let r = open(xlsx_with(&xml, &sst(&[&long])));
    let chunk = r.chunk(0, 0).expect("chunk");
    for cell in &chunk[0].cells {
        assert_eq!(cell.raw.chars().count(), MAX_CELL_CHARS);
        assert_eq!(cell.raw.len(), 2 * MAX_CELL_CHARS);
    }
}

#[test]
fn cells_share_a_number_format_and_write_a_long_text_when_it_is_used() {
    let codes = [("&quot;&lt;&quot;@&quot;&gt;&quot;".to_string(), 164), ("@".repeat(10), 165)];
    let cells = r#"<c r="@" s="1" t="s"><v>0</v></c><c r="B@" s="2" t="s"><v>0</v></c><c r="C@" s="2"><v>12345678</v></c>"#;
    let rows: String = (1..=300).map(|r| format!(r#"<row r="{r}">{}</row>"#, cells.replace("r=\"@", "r=\"A@").replace('@', &r.to_string()))).collect();
    let r = with_codes(&codes, &format!(r#"<worksheet xmlns="{NS}"><sheetData>{rows}</sheetData></worksheet>"#), &sst(&[&"x".repeat(10_000)]));

    let (chunk, next) = (r.chunk(0, 0).expect("chunk"), r.chunk(0, 1).expect("the next one"));
    let first = &chunk[0].cells;
    for row in chunk.iter().chain(next.iter()) {
        for (cell, model) in row.cells.iter().zip(first) {
            let (CellText::Formatted(_, format), CellText::Formatted(_, shared)) = (&cell.text, &model.text) else {
                panic!("kept as value and format");
            };
            assert!(Rc::ptr_eq(format, shared));
        }
        assert!(row.cells[..2].iter().all(|c| Rc::ptr_eq(&c.raw, &r.shared_strings[0])));
    }
    let shown = first[0].text.get();
    assert!(shown.starts_with("<xxx") && shown.len() == 10_002);
    assert_eq!(first[1].text.get().chars().count(), MAX_CELL_CHARS);
    assert_eq!(first[2].text.get().len(), 8 * 10);
}

/// A workbook with a cell format for each of the number format `codes`, after
/// the one of [`STYLES`].
fn with_codes(codes: &[(String, u32)], sheet: &str, strings: &str) -> SmlRenderer {
    let num_fmts: String =
        codes.iter().map(|(code, id)| format!(r#"<numFmt numFmtId="{id}" formatCode="{code}"/>"#)).collect();
    let xfs: String = codes.iter().map(|(_, id)| format!(r#"<xf numFmtId="{id}"/>"#)).collect();
    let styles = STYLES
        .replace("<fonts", &format!("<numFmts>{num_fmts}</numFmts><fonts"))
        .replace("</cellXfs>", &format!("{xfs}</cellXfs>"));
    open(build_xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", &styles),
        ("xl/sharedStrings.xml", strings),
        ("xl/worksheets/sheet1.xml", sheet),
    ]))
}

/// More than a workbook has: a cell whose format, or its number format, is past
/// what is read shows its value as one without a format.
#[test]
fn a_list_of_formats_ends_somewhere() {
    let shown = |codes: &[(String, u32)], s: usize| {
        let cell = format!(r#"<c r="@" s="{s}"><v>5</v></c>"#);
        let r = with_codes(codes, &sheet(1, 1, &cell, ""), &sst(&[]));
        let chunk = r.chunk(0, 0).expect("chunk");
        chunk[0].cells[0].text.get().into_owned()
    };
    let long: Vec<_> = (1000..2100).map(|id| (format!("0{}", r"\x".repeat(500)), id)).collect();
    assert_eq!(shown(&long, 1).len(), 501);
    assert_eq!(shown(&long, 1100), "5", "a megabyte of codes came before this one");

    let many = vec![("0.00".to_string(), 164); 70_000];
    assert_eq!(shown(&many, 65_000), "5.00");
    assert_eq!(shown(&many, 70_000), "5");
}

#[test]
fn a_copy_shares_its_texts_and_ends_at_its_limit() {
    let fc = calibri_font_cache();
    let most = 10 * MAX_CELL_CHARS;
    let copy = |rows, cols| {
        let r = repeated_string(rows, cols);
        let range = CellRange::new(1, 1, rows, cols);
        let copied = r.extract_cell_range_capped(0, range, &fc, MAX_COPY_ROWS, most).expect("copied");
        let texts: Vec<_> = copied.rows.iter().flatten().filter(|c| !c.display.is_empty()).collect();
        assert!(texts.iter().all(|c| Rc::ptr_eq(&c.display, &r.shared_strings[0])));
        assert_eq!(copied.reason, Some("bytes"));
        (copied.row_count, texts.len())
    };
    assert_eq!(copy(200, 1), (9, 9), "whole rows");
    assert_eq!(copy(1, 200), (1, 9), "the first row as far as it goes");
}

#[test]
fn a_copy_of_a_merge_over_all_columns_ends_at_its_limit() {
    let fc = calibri_font_cache();
    let merge = r#"<mergeCells count="1"><mergeCell ref="A1:XFD70"/></mergeCells>"#;
    let r = open(xlsx_with(&sheet(1, 1, r#"<c r="@"><v>7</v></c>"#, merge), &sst(&[])));
    let copied = r
        .extract_cell_range_capped(0, CellRange::new(1, 1, 1, 1), &fc, MAX_COPY_ROWS, MAX_COPY_BYTES)
        .expect("copied");
    assert_eq!((copied.row_count, copied.total_rows), (MAX_COPY_CELLS / 16_384, 70));
    assert_eq!(copied.reason, Some("rows"));
    let anchor = &copied.rows[0][0];
    assert_eq!((&*anchor.display, anchor.covered, anchor.rowspan), ("7", false, copied.row_count));
    assert!(copied.rows.iter().flatten().skip(1).all(|c| c.covered));
}

/// The texts painted into a window 800 pixels high.
fn painted_texts(r: &SmlRenderer, view_w: f64) -> Vec<String> {
    let ops = paint_ops(r, &calibri_font_cache(), 0.0, 0.0, view_w, 800.0, None);
    let texts = ops.into_iter().filter_map(|op| match op {
        DrawCmd::FillText { text, .. } if text.contains("lorem") || text.contains("ipsum") => Some(text),
        _ => None,
    });
    texts.collect()
}

#[test]
fn a_window_full_of_long_texts_draws_what_shows_of_them() {
    let texts = painted_texts(&repeated_string(200, 1), 200.0);
    assert!(texts.len() > 30);
    let full = texts.iter().filter(|t| t.len() == MAX_CELL_CHARS).count();
    assert_eq!(full, crate::sml::render::FULL_TEXT / MAX_CELL_CHARS, "the first are drawn whole");
    assert!(texts[full..].iter().all(|t| t.len() == 256 && t.starts_with("lorem")));

    // Cells to the right of the window are not drawn at all.
    assert_eq!(painted_texts(&repeated_string(1, 50), 180.0).len(), 3);
}

#[test]
fn a_long_text_shows_its_start_middle_or_end() {
    use crate::engine::fonts::FaceCache;
    use crate::sml::model::HAlign;
    use crate::sml::wrap::{shown_part, Ruler};
    let text: String = (0..20_000).map(|i| if i < 10_000 { 'é' } else { 'b' }).collect();
    // Without a font each character is 10 pixels wide.
    let ruler = Ruler { font: None, font_pt: 15.0, faces: &FaceCache::new() };
    let part = |align, reach| {
        let (part, lines) = shown_part(&text, align, None, &ruler, &|lines| lines[0].advance >= reach);
        (&text[part], lines[0].advance)
    };

    let (start, advance) = part(HAlign::Left, 5000.0);
    assert!(text.starts_with(start) && advance >= 5000.0 && start.len() < 5000);
    let (end, advance) = part(HAlign::Right, 5000.0);
    assert!(text.ends_with(end) && advance >= 5000.0 && end.len() < 5000);
    let (middle, _) = part(HAlign::Center, 100.0);
    assert_eq!(middle.len(), 256);
    assert_eq!(part(HAlign::Left, 1e9).0, text, "all of it where there is room");
}

#[test]
fn a_search_looks_through_a_string_once_for_all_its_cells() {
    let fc = calibri_font_cache();
    let r = repeated_string(200, 1);
    assert_eq!(r.search_sheet(0, "IPSUM", ANY_CASE, &fc).len(), 200);
    assert_eq!(r.search_sheet(0, "dolor", ANY_CASE, &fc).len(), 0);

    let chunk = r.chunk(0, 0).expect("chunk");
    let mut search = CellSearch::new("ipsum", ANY_CASE);
    assert!(chunk.iter().all(|row| search.finds(&row.cells[0].text)));
    assert_eq!(search.seen.len(), 1);
}

#[test]
fn two_cells_far_apart_are_not_millions_of_pages() {
    let fc = calibri_font_cache();
    let cells = r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="23300"><c r="XFD23300"><v>2</v></c></row>"#;
    let xml = format!(r#"<worksheet xmlns="{NS}"><sheetData>{cells}</sheetData></worksheet>"#);
    let plan = open(xlsx_with(&xml, &sst(&[]))).sheet_plan(0, &fc).expect("plan");
    assert_eq!(plan.pages.len(), grid::MAX_PAGES);
    assert_eq!(plan.page_of(23_300, 16_384), None, "past the last page");

    let last = plan.pages.len() - 1;
    for page in [0, 1, 440, 441, 442, 250_000, last] {
        let pp = &plan.pages[page];
        let band = &plan.bands[pp.band];
        assert_eq!(plan.page_of(pp.r0, band.min_col), Some(page));
        assert_eq!(plan.page_of(pp.r1, band.max_col), Some(page));
    }
    assert_eq!(plan.page_of(23_301, 1), None, "below the last row");
}

#[test]
fn a_part_that_is_named_many_times_is_read_a_few_times() {
    let xml = sheet(1, 1, r#"<c r="@"><v>1</v></c>"#, "").into_bytes();
    let names = || (1..=5).map(|i| format!("S{i}").into()).collect();
    let (sheets, warnings) = index_sheets(names(), |_| Ok(xml.clone()), &Default::default(), xml.len());
    assert_eq!((sheets.len(), warnings.len()), (3, 2), "one, and copies until the limit is passed");
    let other = |i: usize| sheet(1, 1, &format!(r#"<c r="@"><v>{i}</v></c>"#), "").into_bytes();
    assert_eq!(index_sheets(names(), |i| Ok(other(i)), &Default::default(), 0).0.len(), 5, "as long, but not the same");

    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let pictures = 1..=5;
    let anchor = |i: u32| format!(
        r#"<xdr:oneCellAnchor><xdr:from><xdr:col>0</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{i}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx="9525" cy="9525"/><xdr:pic><xdr:blipFill><a:blip r:embed="rId{i}"/></xdr:blipFill></xdr:pic></xdr:oneCellAnchor>"#
    );
    let drawing = format!("<xdr:wsDr>{}</xdr:wsDr>", pictures.clone().map(anchor).collect::<String>());
    let rel = |id: u32, kind: &str, target: &str| format!(r#"<Relationship Id="rId{id}" Type="{REL}/{kind}" Target="{target}"/>"#);
    let rels = |all: String| format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#);
    let bytes = build_xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", &format!("<workbook><sheets>{}</sheets></workbook>", r#"<sheet name="S" r:id="rId1"/>"#.repeat(3))),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/worksheets/_rels/sheet1.xml.rels", &rels(rel(1, "drawing", "../drawings/drawing1.xml"))),
        ("xl/drawings/drawing1.xml", &drawing),
        ("xl/drawings/_rels/drawing1.xml.rels", &rels(pictures.map(|i| rel(i, "image", "../media/one.png")).collect())),
        ("xl/media/one.png", "0123456789"),
    ]);
    let pictures = |most| {
        let mut package = OpcPackage::open(&bytes);
        let images = drawings::parse_workbook_drawings(package.as_mut(), &ColorCtx::default(), most).images;
        assert!(images.iter().all(|(_, image)| Rc::ptr_eq(&image.data, &images[0].1.data)), "one picture is held once");
        images.len()
    };
    assert_eq!(pictures(usize::MAX), 15, "five places in a drawing, the drawing on three sheets");
    assert_eq!(pictures(0), 10, "the drawing is read once more, then the limit is passed");
}

#[test]
fn a_window_holds_no_more_rows_than_it_has_pixels() {
    let fc = calibri_font_cache();
    let xml = sheet(2000, 1, r#"<c r="@"><v>1</v></c>"#, "")
        .replace("<sheetData>", r#"<sheetFormatPr defaultRowHeight="0.0001"/><sheetData>"#);
    let r = open(xlsx_with(&xml, &sst(&[])));
    let gs = r.ensure_geom(0, &fc).expect("geometry");
    assert_eq!(gs.geom.row_at_y(800.0), 801);
}

#[test]
fn a_merge_covers_all_its_cells_but_the_first() {
    use crate::sml::model::{covered_columns, MergeRegion};
    let merge = MergeRegion { min_row: 2, min_col: 3, max_row: 3, max_col: 9 };
    let row = |row| covered_columns([&merge], row, 2, 5);
    assert_eq!(row(1), [false; 4]);
    assert_eq!(row(2), [false, false, true, true], "C2 is the anchor");
    assert_eq!(row(3), [false, true, true, true]);
}

#[test]
fn a_name_is_not_longer_than_a_name() {
    let fc = calibri_font_cache();
    let long = "n".repeat(5000);
    let workbook = WORKBOOK.replace("Sheet1", &long);
    let styles = STYLES.replace("Calibri", &long);
    let r = open(build_xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", &workbook),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", &styles),
        ("xl/worksheets/sheet1.xml", &sheet(1, 1, r#"<c r="@"><v>1</v></c>"#, "")),
    ]));
    assert_eq!(r.paginate_all(&fc)[0].sheet_name.len(), 255);
    assert_eq!(r.normal_font().family, "Calibri", "a face with such a name is none");
}
