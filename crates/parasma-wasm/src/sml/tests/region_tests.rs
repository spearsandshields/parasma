//! A merged region looks like one cell, on the grid and on paper (§18.3.1.55).

use std::collections::HashMap;

use crate::engine::displaylist::RecordingPainter;
use crate::sml::merges::{parse_merge_ref, MergeRegion, Merges, Walk};
use crate::sml::{grid, render, SmlRenderer};

use super::calibri_font_cache;
use super::look_tests::{drawn, open, views, Drawn};

const YELLOW: &str = "#FFFF00";
const RED: &str = "#FF0000";
const BLUE: &str = "#0000FF";
const PAPER: &str = "#ffffff";
const GRID: &str = "#d4d4d4";
/// The size of a cell where the file names none.
const CELL: (f64, f64) = (61.0, 20.0);

/// Format 0 is plain and 1 yellow. The others have thin edges: 2 to 5 a blue one
/// at the left, right, top, bottom, 6 all four in red, 7 to 10 two in blue as the
/// corners of a box have them, 11 as 6 but yellow.
fn sheet(xml: &str) -> SmlRenderer {
    let border = |sides: &str, rgb: &str| {
        let edge = |name: &str| match sides.contains(name) {
            true => format!(r#"<{name} style="thin"><color rgb="FF{rgb}"/></{name}>"#),
            false => format!("<{name}/>"),
        };
        format!("<border>{}</border>", ["left", "right", "top", "bottom"].map(edge).concat())
    };
    let blue = ["left", "right", "top", "bottom"].map(|side| border(side, "0000FF")).concat();
    let corners = ["left top", "right top", "left bottom", "right bottom"].map(|sides| border(sides, "0000FF")).concat();
    let all = border("left right top bottom", "FF0000");
    let formats: String = (1..=9).map(|border| format!(r#"<xf borderId="{border}"/>"#)).collect();
    open(
        &format!(
            r#"<fonts><font><sz val="11"/><name val="Calibri"/></font></fonts><fills><fill/><fill/><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills><borders><border/>{blue}{all}{corners}</borders><cellXfs><xf/><xf fillId="2"/>{formats}<xf fillId="2" borderId="5"/></cellXfs>"#
        ),
        xml,
    )
}

/// A point of the sheet, counted in columns and rows.
fn at(view: &Drawn, column: f64, row: f64) -> &str {
    view.at(column * CELL.0 + 0.5, row * CELL.1 + 0.5)
}

/// What the sides of a box show, in the middle of each cell along them: left,
/// right, top, bottom. The box goes from one column and row up to another.
fn sides(view: &Drawn, (x0, y0, x1, y1): (u32, u32, u32, u32)) -> [Vec<&str>; 4] {
    let middles = |from: u32, to: u32| (from..to).map(|n| f64::from(n) + 0.5);
    let down = |x: u32| middles(y0, y1).map(|y| at(view, f64::from(x), y)).collect();
    let across = |y: u32| middles(x0, x1).map(|x| at(view, x, f64::from(y))).collect();
    [down(x0), down(x1), across(y0), across(y1)]
}

/// The page `number` of the sheet on paper.
fn page(r: &SmlRenderer, number: usize) -> Drawn {
    let fc = calibri_font_cache();
    let page = &r.paginate_all(&fc)[number];
    let paper = RecordingPainter::new();
    render::paint_sheet_page(&paper, page, 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None)
        .expect("paper");
    drawn(paper.take(), grid::gutter_dims(page))
}

/// The grid from row `row` on, counted from 0.
fn grid_from(r: &SmlRenderer, row: u32, rows: u32) -> Drawn {
    let rec = RecordingPainter::new();
    let y = f64::from(row) * CELL.1;
    r.paint_grid_into(&rec, 0, 0.0, y, 1200.0, 600.0, 1.0, &calibri_font_cache(), &Default::default(), None, None, None)
        .expect("grid");
    drawn(rec.take(), (grid::row_gutter_width_for_max_row(rows), grid::COL_GUTTER_H))
}

#[test]
fn a_box_around_a_merged_region_has_the_edges_of_the_cells_along_it() {
    // B2:D4, a box as Excel writes it: each cell has the edges that are its own.
    let r = sheet(
        r#"<sheetData><row r="1"><c r="A1"/></row>
<row r="2"><c r="B2" s="7"><v>1</v></c><c r="C2" s="4"/><c r="D2" s="8"/></row>
<row r="3"><c r="B3" s="2"/><c r="C3" s="6"/><c r="D3" s="3"/></row>
<row r="4"><c r="B4" s="9"/><c r="C4" s="5"/><c r="D4" s="10"/></row>
<row r="6"><c r="F6"/></row></sheetData><mergeCells><mergeCell ref="B2:D4"/></mergeCells>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!(sides(&view, (1, 1, 4, 4)), [[BLUE; 3]; 4]);
        for (column, row) in [(2.0, 1.5), (3.0, 2.5), (1.5, 2.0), (2.5, 3.0), (2.5, 2.5)] {
            assert_eq!(at(&view, column, row), PAPER, "the cell in the middle shows no edge, nor does the grid");
        }
    }
}

#[test]
fn an_edge_is_as_long_as_the_cells_that_have_it() {
    // B2:D3, of which only the first cell and the last one have edges.
    let r = sheet(
        r#"<sheetData><row r="1"><c r="A1"/></row><row r="2"><c r="B2" s="6"/></row><row r="3"><c r="D3" s="10"/></row>
<row r="5"><c r="F5"/></row></sheetData><mergeCells><mergeCell ref="B2:D3"/></mergeCells>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!(
            sides(&view, (1, 1, 4, 3)),
            [vec![RED, GRID], vec![GRID, BLUE], vec![RED, GRID, GRID], vec![GRID, GRID, BLUE]]
        );
        assert_eq!([at(&view, 2.0, 1.5), at(&view, 1.5, 2.0)], [PAPER; 2], "edges of B2 inside of the region");
    }
}

#[test]
fn a_region_whose_first_cell_is_not_written_looks_as_its_row_or_column() {
    let r = sheet(
        r#"<cols><col min="2" max="2" style="1"/><col min="5" max="5" style="11"/></cols><sheetData>
<row r="1"><c r="A1"/><c r="H1"><v>1</v></c></row>
<row r="2"><c r="C2"/></row>
<row r="4" s="1" customFormat="1"/>
<row r="6"><c r="A6" s="11"/></row></sheetData>
<mergeCells><mergeCell ref="B2:C2"/><mergeCell ref="C4:D5"/><mergeCell ref="E2:F2"/></mergeCells>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!([at(&view, 1.5, 1.5), at(&view, 2.5, 1.5)], [YELLOW; 2], "from its column, over a written cell");
        assert_eq!([at(&view, 2.5, 3.5), at(&view, 3.5, 4.5)], [YELLOW; 2], "from its row, and below it");
        assert_eq!(
            sides(&view, (4, 1, 6, 2)),
            [vec![RED], vec![GRID], vec![RED, YELLOW], vec![RED, GRID]],
            "the edges of column E, but none inside"
        );
        assert_eq!(at(&view, 5.0, 1.5), YELLOW);
    }
}

#[test]
fn a_region_without_a_format_shows_no_gridlines_wherever_it_ends() {
    // B2:C3 has no cell at all. E5:J9 begins in the last written row and column.
    let r = sheet(
        r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="5"><c r="E5"><v>1</v></c></row></sheetData>
<mergeCells><mergeCell ref="B2:C3"/><mergeCell ref="E5:J9"/></mergeCells>"#,
    );
    for view in views(&r, &calibri_font_cache()) {
        assert_eq!([at(&view, 2.0, 1.5), at(&view, 1.5, 2.0)], [PAPER; 2]);
        assert_eq!(sides(&view, (1, 1, 3, 3)), [[GRID; 2]; 4]);
    }
    let [on_grid, _] = views(&r, &calibri_font_cache());
    assert_eq!([at(&on_grid, 5.0, 4.5), at(&on_grid, 9.0, 8.5), at(&on_grid, 9.5, 8.0)], [PAPER; 3]);
    assert_eq!(sides(&on_grid, (4, 4, 10, 9)), [vec![GRID; 5], vec![GRID; 5], vec![GRID; 6], vec![GRID; 6]]);
}

#[test]
fn the_grid_and_paper_show_the_same_regions() {
    let r = sheet(
        r#"<cols><col min="3" max="3" hidden="1"/><col min="7" max="7" style="1"/></cols><sheetData>
<row r="1"><c r="A1" s="11" t="s"><v>0</v></c><c r="B1" s="6"/><c r="D1" s="3"/></row>
<row r="3"><c r="B3" s="2"/><c r="E3" s="11"/></row><row r="4" hidden="1"><c r="B4" s="2"/></row><row r="5"><c r="B5" s="5"/></row>
<row r="7" s="6" customFormat="1"/><row r="9"><c r="H9"><v>1</v></c></row></sheetData>
<mergeCells><mergeCell ref="A1:D1"/><mergeCell ref="B3:D5"/><mergeCell ref="E3:F4"/><mergeCell ref="G2:H8"/><mergeCell ref="A7:B8"/></mergeCells>"#,
    );
    let [on_grid, on_paper] = views(&r, &calibri_font_cache());
    // Hidden are column C and row 4. The grid has its headings over the lines at
    // the edge of the sheet, so the points begin half a cell from it.
    let points = (1..16).flat_map(|y| (1..14).map(move |x| (f64::from(x) / 2.0, f64::from(y) / 2.0)));
    let look = |view: &Drawn| points.clone().map(|(x, y)| at(view, x, y).to_string()).collect::<Vec<_>>();
    let shown = look(&on_grid);
    assert_eq!(shown, look(&on_paper));
    assert!([YELLOW, RED, BLUE, GRID, PAPER].iter().all(|color| shown.iter().any(|c| c == color)));
}

#[test]
fn a_page_shows_the_part_of_a_region_that_lies_on_it() {
    // B45:C55 over a page break, yellow, with an edge at each side of each cell.
    let rows: String = (1..=60)
        .map(|row| format!(r#"<row r="{row}"><c r="A{row}"/><c r="B{row}" s="11"/><c r="C{row}" s="6"/></row>"#))
        .collect();
    let rows = rows.replace(r#"<c r="B45" s="11"/>"#, r#"<c r="B45" s="11" t="s"><v>0</v></c>"#);
    let r = sheet(&format!(r#"<sheetData>{rows}</sheetData><mergeCells><mergeCell ref="B45:C55"/></mergeCells>"#));
    let pages = r.paginate_all(&calibri_font_cache());
    assert_eq!(pages.len(), 2);
    let break_at = pages[0].row_numbers.len() as u32;
    assert!((45..55).contains(&break_at), "the break is inside: after row {break_at}");

    let [first, second] = [0, 1].map(|number| page(&r, number));
    for (view, top, foot) in [(&first, 44, break_at), (&second, 0, 55 - break_at)] {
        for row in top..foot {
            let y = f64::from(row) + 0.5;
            assert_eq!([1.0, 1.5, 2.0, 2.5, 3.0].map(|x| at(view, x, y)), [RED, YELLOW, YELLOW, YELLOW, RED]);
        }
    }
    let texts = |view: &Drawn| view.texts.iter().filter(|text| text.text == "plain").count();
    assert_eq!((texts(&first), texts(&second)), (1, 0), "the text is where the region begins");
    let across = |view: &Drawn, y: u32| sides(view, (1, y, 3, y + 1))[2].iter().map(|c| c.to_string()).collect::<Vec<_>>();
    assert_eq!([across(&first, 44), across(&second, 55 - break_at)], [[RED; 2]; 2], "its top and its foot");
    let inside = across(&second, 1);
    assert_eq!(inside, [YELLOW; 2]);

    // The grid scrolled to the same row shows the same.
    let on_grid = grid_from(&r, break_at, 60);
    for (x, y) in [(1.0, 0.5), (1.5, 0.5), (2.0, 1.5), (3.0, 2.5), (1.5, f64::from(55 - break_at)), (2.5, 1.0)] {
        assert_eq!(at(&on_grid, x, y), at(&second, x, y), "at {x}, {y}");
    }
}

#[test]
fn a_long_text_ends_at_a_merged_region_in_each_of_its_rows() {
    // A1 to A3 have a text that runs over, C1:D3 has one too.
    let long = |row: u32| format!(r#"<c r="A{row}" t="s"><v>1</v></c>"#);
    let r = sheet(&format!(
        r#"<sheetData><row r="1">{}<c r="C1" s="1" t="s"><v>0</v></c></row><row r="2">{}</row><row r="3">{}</row><row r="4">{}</row></sheetData><mergeCells><mergeCell ref="C1:D3"/></mergeCells>"#,
        long(1), long(2), long(3), long(4)
    ));
    let fc = calibri_font_cache();
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, 0.0, 0.0, 1200.0, 600.0, 1.0, &fc, &Default::default(), None, None, None).expect("grid");
    let cuts: Vec<f64> = rec
        .take()
        .into_iter()
        .filter_map(|cmd| match cmd {
            crate::engine::displaylist::DrawCmd::Rect { w, h, .. } if h == CELL.1 => Some(w),
            _ => None,
        })
        .collect();
    assert_eq!(cuts[..3], [2.0 * CELL.0; 3], "up to column C");
    assert!(cuts[3] > 4.0 * CELL.0, "below it");
}

#[test]
fn of_two_regions_that_share_a_cell_the_first_one_counts() {
    let refs = ["C3:D4", "B2:C3", "A1", "B4:B5", "C2:E2", "nonsense", "B4:C6"];
    let merges = Merges::new(refs.iter().filter_map(|r| parse_merge_ref(r)));
    let named = |m: &MergeRegion| format!("{}{}:{}{}", grid::col_letters(m.min_col), m.min_row, grid::col_letters(m.max_col), m.max_row);
    assert_eq!(merges.iter().map(named).collect::<Vec<_>>(), ["B2:C3", "B4:B5"]);
}

#[test]
fn regions_are_found_by_rows_and_columns_wherever_they_begin() {
    // One down the whole sheet, and one of two rows in each second row.
    let whole = MergeRegion { min_row: 1, min_col: 1, max_row: 1_048_576, max_col: 1 };
    let small = (0..500).map(|n| MergeRegion { min_row: 2 * n + 1, min_col: 2, max_row: 2 * n + 2, max_col: 4 });
    let merges = Merges::new(small.chain([whole]));
    let firsts = |found: Vec<MergeRegion>| found.iter().map(MergeRegion::first).collect::<Vec<_>>();
    assert_eq!(firsts(merges.within((500, 503), (1, 9))), [(1, 1), (499, 2), (501, 2), (503, 2)]);
    assert_eq!(firsts(merges.within((5000, 6000), (1, 9))), [(1, 1)]);
    assert_eq!(firsts(merges.within((500, 503), (4, 9))), [(499, 2), (501, 2), (503, 2)]);
    assert_eq!(merges.at(500, 4).map(|m| m.first()), Some((499, 2)));
    assert_eq!((merges.at(500, 5), merges.at(2000, 2)), (None, None));
    let mut walk = Walk::new(merges.within((1, 1000), (1, 9)));
    for row in [1, 2, 500, 1000] {
        assert_eq!(walk.over_row(row).count(), 2, "row {row}");
        assert_eq!(walk.over(row, 3).map(|m| m.contains(row, 3)), Some(true));
        assert!(walk.over(row, 5).is_none());
    }
    assert_eq!(walk.over_row(1001).count(), 1);
}
