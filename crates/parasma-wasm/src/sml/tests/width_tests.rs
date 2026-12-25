//! Column widths: what the file stores, in digits of the workbook's Normal font
//! (§18.3.1.13, §18.3.1.81), and that all that stands on the columns follows.

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::fonts::FontCache;
use crate::sml::grid::{self, file_width_to_px};
use crate::sml::model::{ColWidth, SheetFont};
use crate::sml::render::paint_sheet_page;
use crate::sml::SmlRenderer;

use super::{build_xlsx, calibri_font_cache, sst, CONTENT_TYPES, ROOT_RELS, WORKBOOK, WORKBOOK_RELS};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

fn font(family: &str, size_pt: f64) -> SheetFont {
    SheetFont { family: family.into(), size_pt }
}

fn sheet(before_data: &str) -> String {
    format!(r#"<worksheet xmlns="{NS}">{before_data}<sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#)
}

fn open(styles: &str, sheet: &str) -> SmlRenderer {
    let styles = format!(r#"<styleSheet xmlns="{NS}">{styles}</styleSheet>"#);
    SmlRenderer::from_xlsx(build_xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", &styles),
        ("xl/sharedStrings.xml", &sst(&["text"])),
        ("xl/worksheets/sheet1.xml", sheet),
    ]))
    .expect("from_xlsx")
}

#[test]
fn a_digit_is_the_named_fonts_at_its_size() {
    // The file names the font, so no font need be loaded, and a loaded stand-in
    // with other digits (Arimo as Calibri: 8 pixels) changes nothing.
    for fc in [FontCache::new(), calibri_font_cache()] {
        for (family, size, px) in [
            ("Calibri", 11.0, 7.0), ("calibri", 12.0, 8.0), ("Arial", 10.0, 7.0), ("Arial", 12.0, 9.0),
            ("Verdana", 10.0, 8.0), ("Aptos Narrow", 12.0, 8.0), ("游ゴシック", 11.0, 8.0), ("ＭＳ Ｐゴシック", 11.0, 7.0),
        ] {
            assert_eq!(font(family, size).digit_px(&fc), px, "{family} {size}");
        }
    }
    // A font with no known digits: the loaded face's, else Calibri's.
    assert_eq!(font("Nowhere Sans", 11.0).digit_px(&calibri_font_cache()), 8.0);
    assert_eq!(font("Nowhere Sans", 11.0).digit_px(&FontCache::new()), 7.0);
}

#[test]
fn a_stored_width_has_its_padding_in_it() {
    // 9.140625 is what Excel writes for a column of 64 pixels.
    for (width, px) in [(9.140625, 64.0), (8.7109375, 61.0), (20.0, 140.0), (0.0, 0.0), (-3.0, 0.0), (f64::NAN, 0.0)] {
        assert_eq!(ColWidth::Stored(width).px(7.0), px, "{width}");
    }
    assert_eq!(ColWidth::Digits(10).px(8.0), 85.0, "ten digits and 5 pixels");
}

#[test]
fn columns_without_a_width_take_the_sheets_default() {
    let fc = FontCache::new();
    let calibri = r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts>"#;
    for (format, px) in [
        ("", 61.0),
        (r#"<sheetFormatPr defaultRowHeight="15"/>"#, 61.0),
        (r#"<sheetFormatPr baseColWidth="10" defaultRowHeight="15"/>"#, 75.0),
        (r#"<sheetFormatPr baseColWidth="10" defaultColWidth="9.140625" defaultRowHeight="15"/>"#, 64.0),
    ] {
        let r = open(calibri, &sheet(format));
        assert_eq!(r.indexes[0].col_px(2, r.normal_font().digit_px(&fc)), px, "{format}");
    }
}

const THREE_FONTS: &str = r#"<fonts><font><sz val="20"/><name val="Verdana"/></font><font><sz val="10"/><name val="Arial"/></font><font><sz val="11"/><name val="Calibri"/></font></fonts>"#;

#[test]
fn the_normal_style_names_the_font_that_is_measured() {
    let named = |styles: &str| open(&format!("{THREE_FONTS}{styles}"), &sheet("")).normal_font().clone();
    // By its built-in number, wherever it stands in the list (§18.8.7).
    let styles = r#"<cellStyleXfs><xf fontId="2"/><xf fontId="1"/></cellStyleXfs><cellStyles><cellStyle name="Other" xfId="0"/><cellStyle name="Standard" xfId="1" builtinId="0"/></cellStyles>"#;
    assert_eq!(named(styles), font("Arial", 10.0));
    assert_eq!(named(r#"<cellStyleXfs><xf fontId="2"/></cellStyleXfs>"#), font("Calibri", 11.0), "no named styles");
    assert_eq!(named(""), font("Verdana", 20.0), "no style formats");
    assert_eq!(*open("", &sheet("")).normal_font(), font("Calibri", 11.0), "no fonts");
    let broken = r#"<fonts><font><sz val="1e300"/><name val=" "/></font></fonts>"#;
    assert_eq!(*open(broken, &sheet("")).normal_font(), font("Calibri", 11.0), "no font that could be drawn");
}

#[test]
fn plain_text_is_as_large_as_its_font_record() {
    let fc = calibri_font_cache();
    let r = open(r#"<fonts><font><sz val="10"/><name val="Calibri"/></font></fonts>"#, &sheet(""));
    let rec = RecordingPainter::new();
    let none = std::collections::HashMap::new();
    paint_sheet_page(&rec, &r.paginate_all(&fc)[0], 0.0, 0.0, 816.0, 1056.0, &fc, &Default::default(), &none, None)
        .expect("paint");
    let cmds = rec.take();
    let at = cmds.iter().position(|c| matches!(c, DrawCmd::FillText { text, .. } if text == "text")).expect("the cell's text");
    let set = cmds[..at].iter().rev().find_map(|c| match c {
        DrawCmd::SetFont(f) => Some(f.as_str()),
        _ => None,
    });
    assert!(set.is_some_and(|f| f.contains("10pt")), "{set:?}");
}

#[test]
fn what_stands_on_the_columns_follows_their_width() {
    // Columns of 140, 35 and 64 pixels; the first is frozen and the picture is
    // anchored one pixel into the second.
    let fc = calibri_font_cache();
    let bytes = super::drawing_tests::xlsx_with_drawing_on(
        super::drawing_tests::DRAWING_TWO_CELL,
        r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" topLeftCell="B1" state="frozen"/></sheetView></sheetViews><cols><col min="1" max="1" width="20" customWidth="1"/><col min="2" max="2" width="5" customWidth="1"/><col min="3" max="3" width="9.140625"/></cols>"#,
    );
    let r = SmlRenderer::from_xlsx(bytes).expect("from_xlsx");
    let gs = r.ensure_geom(0, &fc).expect("geom");
    let geom = &gs.geom;
    assert_eq!(geom.col_rails(), [0.0, 140.0, 175.0, 239.0]);
    assert_eq!((geom.objects[0].frame.0, geom.objects[0].frame.2), (141.0, 34.0), "the picture on the grid");
    assert_eq!(r.paginate_all(&fc)[0].objects[0].frame.0, 141.0, "and on paper");
    assert_eq!(r.pane_bands(0, &fc).expect("a frozen pane").band_w, 140.0);
    let gutter = grid::row_gutter_width_for_max_row(geom.max_row);
    let col_at = |x: f64| r.grid_hit_test(0, gutter + x, 30.0, 0.0, 0.0, &fc).expect("hit").col;
    assert_eq!([139.0, 141.0, 174.0, 176.0].map(col_at), [1, 2, 2, 3]);
    let sel = crate::sml::select::CellSelection {
        sheet: 0,
        range: crate::sml::select::CellRange::new(1, 2, 2, 3),
        anchor_row: 1,
        anchor_col: 2,
    };
    let paint = crate::sml::select::cell_sel_paint(geom, &Default::default(), &sel);
    assert_eq!((paint.x0, paint.x1), (140.0, 239.0));
    // The rails come from the one §18.3.1.13 rule.
    assert_eq!(file_width_to_px(5.0, 7.0), 35.0);
}
