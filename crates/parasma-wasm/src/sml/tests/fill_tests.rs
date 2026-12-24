//! What cells are filled with (§18.8.20): colours, patterns and gradients.

use std::cell::Cell;
use std::collections::HashMap;

use ooxml_sml::types::{Fill, PatternFill, PatternType};

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::paint::tile_on_pixels;
use crate::engine::transform::Mat;
use crate::sml::fill::{CellFill, MOST_PATTERNS};
use crate::sml::model::ColorCtx;
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::open;

const RED_ON_BLUE: &str = r#"<patternFill patternType="darkGrid"><fgColor rgb="FFFF0000"/><bgColor rgb="FF0000FF"/></patternFill>"#;

/// Format 1 has the first of `fills`, 2 the second, and so on. Format 0 is plain.
fn sheet(fills: &[&str], xml: &str) -> SmlRenderer {
    let records: String = fills.iter().map(|fill| format!("<fill>{fill}</fill>")).collect();
    let formats: String = (1..=fills.len()).map(|at| format!(r#"<xf fillId="{at}"/>"#)).collect();
    open(&format!("<fonts><font/></fonts><fills><fill/>{records}</fills><borders><border/></borders><cellXfs><xf/>{formats}</cellXfs>"), xml)
}

/// What format 1 is filled with.
fn read(fill: &str) -> Option<CellFill> {
    sheet(&[fill], "<sheetData/>").formats.get(1).fill.as_deref().cloned()
}

fn grid(r: &SmlRenderer, (x, y): (f64, f64)) -> Vec<DrawCmd> {
    let rec = RecordingPainter::new();
    r.paint_grid_into(&rec, 0, x, y, 1200.0, 600.0, 1.0, &calibri_font_cache(), &HashMap::new(), None, None, None).expect("grid");
    rec.take()
}

fn solid(color: &str) -> Option<CellFill> {
    Some(CellFill::Solid(color.into()))
}

/// Measured in Excel for Mac, but for the colour of the lines that names none.
#[test]
fn a_fill_has_the_colours_that_excel_gives_it() {
    let pattern = |kind: &str, colors: &str| read(&format!(r#"<patternFill patternType="{kind}">{colors}</patternFill>"#));
    assert_eq!(pattern("solid", r#"<fgColor rgb="FF4472C4" tint="0.59999389629810485"/>"#), solid("#B4C7E7"));
    assert_eq!(pattern("solid", r#"<fgColor rgb="FF4472C4" tint="-0.249977111117893"/>"#), solid("#2F5597"));
    assert_eq!(pattern("solid", r#"<fgColor indexed="10" tint="0.4"/>"#), solid("#FF6666"));
    for white in ["", r#"<fgColor indexed="64"/>"#, r#"<fgColor indexed="65"/>"#, r#"<fgColor auto="1"/>"#, r#"<bgColor rgb="FF0000FF"/>"#] {
        assert_eq!(pattern("solid", white), solid("#FFFFFF"), "{white}");
    }
    let colors = |fill: Option<CellFill>| match fill {
        Some(CellFill::Pattern(_, front, back)) => (front, back),
        other => panic!("a pattern, not {other:?}"),
    };
    let named = |front: &str, back: &str| (front.to_string(), back.to_string());
    assert_eq!(colors(read(RED_ON_BLUE)), named("#FF0000", "#0000FF"));
    assert_eq!(colors(pattern("lightGray", r#"<fgColor rgb="FFFF0000"/>"#)), named("#FF0000", "#FFFFFF"));
    assert_eq!(colors(pattern("gray125", r#"<bgColor indexed="64"/>"#)), named("#000000", "#FFFFFF"));
    assert_eq!(pattern("none", r#"<fgColor rgb="FFFF0000"/>"#), None);
    assert_eq!(read(r#"<patternFill><fgColor rgb="FFFF0000"/></patternFill>"#), None, "no kind of pattern is none");
}

/// The names of §18.18.55 say how much of a grey is ink, and each dark pattern has more
/// of it than the light one.
#[test]
fn every_pattern_has_a_tile_of_its_own() {
    use PatternType as P;
    let tile = |kind: P| {
        let record = PatternFill { pattern_type: Some(kind), ..Default::default() };
        let fill = Fill { pattern_fill: Some(Box::new(record)), ..Default::default() };
        match CellFill::read(&fill, &ColorCtx::default(), &Cell::new(1)) {
            Some(CellFill::Pattern(pixels, ..)) => pixels,
            other => panic!("{kind:?} is {other:?}"),
        }
    };
    let ink = |kind: P| tile(kind).count_ones();
    assert_eq!([P::DarkGray, P::MediumGray, P::LightGray, P::Gray125, P::Gray0625].map(ink), [24, 16, 8, 4, 2]);
    let pairs = [
        (P::DarkHorizontal, P::LightHorizontal), (P::DarkVertical, P::LightVertical), (P::DarkDown, P::LightDown),
        (P::DarkUp, P::LightUp), (P::DarkGrid, P::LightGrid), (P::DarkTrellis, P::LightTrellis),
    ];
    assert!(pairs.iter().all(|&(dark, light)| ink(dark) > ink(light)));
    let mut tiles: Vec<u32> = pairs.iter().flat_map(|&(dark, light)| [tile(dark), tile(light)]).collect();
    tiles.sort();
    tiles.dedup();
    assert_eq!(tiles.len(), 12);
}

#[test]
fn a_pattern_is_set_once_and_joins_from_cell_to_cell() {
    let other = r#"<patternFill patternType="gray125"/>"#;
    let r = sheet(
        &[RED_ON_BLUE, other],
        r#"<cols><col min="5" max="5" style="1"/></cols><sheetData><row r="1"><c r="A1" s="1"/><c r="B1" s="2"/><c r="C1" s="1"/></row></sheetData>"#,
    );
    let shown = |scroll| {
        let mut sets = 0;
        let mut areas = Vec::new();
        for cmd in grid(&r, scroll) {
            match cmd {
                DrawCmd::SetPatternFill { .. } => sets += 1,
                DrawCmd::PatternOnPixels { x0, y0, x, y, size, .. } => areas.push((x0 - x, y0 - y, x, y, size)),
                _ => {}
            }
        }
        (sets, areas)
    };
    let (sets, areas) = shown((0.0, 0.0));
    assert_eq!((sets, areas.len()), (2, 5), "a command for each cell, and for the column beside and below them");
    let corner = areas[0];
    assert!(areas.iter().all(|area| (area.2, area.3, area.4) == (corner.2, corner.3, 8.0)), "all count from one place: {areas:?}");
    assert!(areas.contains(&(0.0, 0.0, corner.2, corner.3, 8.0)), "which is the corner of the sheet: {areas:?}");
    let (_, moved) = shown((5.0, 0.0));
    assert!(moved.iter().all(|area| (area.2, area.3) == (corner.2 - 5.0, corner.3)), "and moves with it: {moved:?}");
}

/// However far a sheet is scrolled, a pixel of a pattern is whole pixels of the screen,
/// and a step of one pixel moves the pattern by one.
#[test]
fn a_pattern_does_not_crawl() {
    for scale in [1.0, 1.25, 2.0, 2.5, 0.4] {
        let corner = |scrolled: f64| {
            let [pixel, _, _, top] = tile_on_pixels(Some(Mat::scale_translate(scale, scale, 0.0, 0.0)), 0.0, 13.0 - scrolled / scale, 8.0);
            (pixel * scale, top * scale)
        };
        for far in [0.0, 1000.0, 20_000_000.0] {
            let (pixel, top) = corner(far);
            assert!((pixel - f64::max(1.0, (scale + 1e-6).round())).abs() < 1e-9, "{pixel} at {scale}");
            for step in 1..20 {
                let moved = (top - f64::from(step) - corner(far + f64::from(step)).1) / (8.0 * pixel);
                assert!((moved - moved.round()).abs() < 1e-6, "{step} at {scale} from {far}: {moved}");
            }
        }
    }
}

#[test]
fn a_gradient_begins_anew_in_each_cell() {
    let gradient = r#"<gradientFill degree="90"><stop position="0"><color rgb="FF92D050"/></stop><stop position="1"><color theme="0"/></stop></gradientFill>"#;
    let r = sheet(&[gradient], r#"<sheetData><row r="1"><c r="B1" s="1"/></row><row r="3" s="1" customFormat="1"/></sheetData>"#);
    let axes: Vec<_> = grid(&r, (0.0, 0.0))
        .into_iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::SetLinearGradient { x0, y0, y1, stops, .. } => Some((x0, y0, y1, stops)),
            _ => None,
        })
        .collect();
    assert!(axes.len() > 10, "in the cells of a row that are not written too");
    let stops = vec![(0.0, "#92D050".to_string()), (1.0, "#FFFFFF".to_string())];
    assert!(axes.iter().all(|(_, top, foot, colors)| foot - top == 20.0 && *colors == stops), "{axes:?}");
    assert!(axes.windows(2).all(|two| two[0].0 != two[1].0), "{axes:?}");
}

#[test]
fn a_gradient_from_a_rectangle_is_one_colour_between_its_own() {
    let path = r#"<gradientFill type="path" left="0.5" right="0.5"><stop position="0"><color rgb="FF000000"/></stop><stop position="1"><color rgb="FF6496C8"/></stop></gradientFill>"#;
    assert_eq!(read(path), solid("#324B64"));
    assert_eq!(read("<gradientFill/>"), None, "without a colour it is nothing");
}

/// A canvas takes no gradient that is not in numbers.
#[test]
fn numbers_of_a_gradient_that_are_none_count_as_zero() {
    let odd = r#"<gradientFill degree="NaN"><stop position="NaN"><color rgb="FF000000"/></stop><stop position="7"><color rgb="FFFFFFFF"/></stop></gradientFill>"#;
    assert_eq!(read(odd), Some(CellFill::Linear(vec![(0.0, "#000000".into()), (0.0, "#FFFFFF".into())], 0.0)));
}

/// Each pattern that a view shows takes a canvas of its own to draw.
#[test]
fn of_too_many_patterns_the_later_ones_are_plain() {
    let r = sheet(&vec![RED_ON_BLUE; MOST_PATTERNS + 1], "<sheetData/>");
    let fill = |place: usize| r.formats.get(place as u16).fill.as_deref().cloned();
    assert_eq!(fill(MOST_PATTERNS), read(RED_ON_BLUE));
    assert_eq!(fill(MOST_PATTERNS + 1), solid("#800080"), "half of each colour");
}

/// Measured in Excel for Mac: such a sheet is filled to its last cell.
#[test]
fn the_fill_of_the_first_format_has_no_end_on_the_grid_and_asks_for_no_page() {
    let yellow = r#"<fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill>"#;
    let at = |fill: &str| {
        open(
            &format!("<fonts><font/></fonts><fills>{fill}</fills><borders><border/></borders><cellXfs><xf/></cellXfs>"),
            r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData>"#,
        )
    };
    let (filled, plain) = (at(yellow), at("<fill/>"));
    let cmds = grid(&filled, (3000.0, 50_000.0));
    let after = cmds.iter().position(|cmd| *cmd == DrawCmd::SetFillStyle("#FFFF00".into())).expect("the colour, far from the last cell");
    let DrawCmd::FillOnPixels { x0, y0, x1, y1, .. } = cmds[after + 1] else { panic!("a box") };
    assert!(x0 <= 40.0 && y0 <= 13.0 && x1 >= 1200.0 && y1 >= 600.0, "the whole view, not {:?}", cmds[after + 1]);
    let fonts = calibri_font_cache();
    let pages = [&filled, &plain].map(|r| r.paginate_all(&fonts));
    assert_eq!(pages[0].len(), pages[1].len());
    assert_eq!(pages[0][0].col_rails, pages[1][0].col_rails);
}
