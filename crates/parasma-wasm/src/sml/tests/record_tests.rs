//! A page of a sheet as the worker records it for the main thread to draw.

use std::collections::HashMap;

use crate::cull::Rect;
use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::sml::render::{self, SearchHighlight};
use crate::{LoadedDoc, Viewer};

use super::calibri_font_cache;
use super::drawing_tests::{xlsx_with_drawing, DRAWING_TWO_CELL};

/// The viewer with `bytes` open, laid out into pages.
fn open(bytes: Vec<u8>) -> Viewer {
    let mut viewer = Viewer::new().expect("a viewer");
    viewer.font_cache = calibri_font_cache();
    viewer.load_xlsx(bytes).expect("a workbook");
    let LoadedDoc::Sml(sml) = &viewer.loaded else { panic!("no spreadsheet") };
    *viewer.sml_pages.borrow_mut() = sml.paginate_all(&viewer.font_cache);
    viewer
}

/// The texts of `list` and where they are drawn.
fn texts(list: &[DrawCmd]) -> Vec<(&str, f64, f64)> {
    let mut texts = Vec::new();
    for cmd in list {
        if let DrawCmd::FillText { text, x, y } = cmd {
            texts.push((text.as_str(), *x, *y));
        }
    }
    texts
}

fn fills(list: &[DrawCmd], color: &str) -> usize {
    list.iter().filter(|cmd| matches!(cmd, DrawCmd::SetFillStyle(c) if c == color)).count()
}

/// The recorded page is the page that a canvas gets: the same commands, with the
/// picture, the chart and the matches of a search.
#[test]
fn a_page_records_what_a_canvas_draws() {
    let chart = std::fs::read("../../fixtures/spreadsheet/chart.xlsx").expect("the fixture");
    for (bytes, query) in [(xlsx_with_drawing(DRAWING_TWO_CELL), "x"), (chart, "a")] {
        let viewer = open(bytes);
        *viewer.search_query.borrow_mut() = query.to_string();
        let recorded = viewer.record_page(0, None).expect("the page records");

        let canvas = RecordingPainter::new();
        let size = &viewer.page_size;
        let highlight = SearchHighlight {
            needle: query,
            opts: Default::default(),
            fill: crate::SEARCH_FILL_COLOR,
            alpha: crate::SEARCH_FILL_ALPHA,
            active: crate::SEARCH_ACTIVE_ALPHA,
            active_fill: crate::SEARCH_ACTIVE_COLOR,
            active_shape: None,
            active_ref: None,
        };
        render::paint_sheet_page(
            &canvas,
            &viewer.sml_pages.borrow()[0],
            size.margin_left_px,
            size.margin_top_px,
            size.width_px,
            size.height_px,
            &viewer.font_cache,
            &HashMap::new(),
            &viewer.chart_paint(&viewer.chart_xml.borrow(), "").expect("a workbook"),
            Some(&highlight),
        )
        .expect("the page paints");
        assert_eq!(recorded, canvas.take());
        assert!(!texts(&recorded).is_empty(), "the text of the cells");
        assert!(fills(&recorded, crate::SEARCH_FILL_COLOR) > 0, "the matches");
        let pictures = recorded.iter().filter(|cmd| matches!(cmd, DrawCmd::DrawImage { .. })).count();
        assert!(pictures + fills(&recorded, "#4472c4") > 0, "a picture or the bars of a chart");
    }
}

/// A slice of the page counts from its own corner and has only its rows.
#[test]
fn a_slice_of_a_page_counts_from_its_corner() {
    let viewer = open(xlsx_with_drawing(DRAWING_TWO_CELL));
    let whole = viewer.record_page(0, None).expect("the page records");
    let at: Vec<_> = texts(&whole).into_iter().filter(|text| text.0 == "x").collect();
    let [(_, _, first), (_, x, second)] = at[..] else { panic!("two cells: {at:?}") };

    let corner = (x - 5.0, (first + second) / 2.0);
    let win = Rect { x0: corner.0, y0: corner.1, x1: x + 40.0, y1: second + 40.0 };
    let slice = viewer.record_page(0, Some(&win)).expect("the slice records");
    let shown: Vec<_> = texts(&slice).into_iter().filter(|text| text.0 == "x").collect();
    assert_eq!(shown, [("x", x - corner.0, second - corner.1)]);
}
