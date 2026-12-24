//! How a plain cell looks, on the grid and on paper: its workbook's own font,
//! black, at the foot of its row, and nothing left to the program that wrote it
//! to say twice (§18.8.10, §18.8.45, §18.18.88).

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::fonts::{font_metrics, FontCache, FontMetrics};
use crate::sml::select::CellRange;
use crate::sml::{grid, render, SmlRenderer};
use crate::SearchOpts;

use super::{build_xlsx, calibri_font_cache, sst, CONTENT_TYPES, ROOT_RELS, WORKBOOK, WORKBOOK_RELS};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// A text in a cell: its baseline and its start, from the corner of the first
/// cell.
#[derive(Debug, Clone, PartialEq)]
struct Text {
    text: String,
    font: String,
    color: String,
    x: f64,
    y: f64,
}

/// What a view draws for its cells.
#[derive(Debug, Default)]
pub(super) struct Drawn {
    texts: Vec<Text>,
    /// The colour of each filled rectangle and its place, from the same corner.
    fills: Vec<(String, (f64, f64, f64, f64))>,
    /// The colour of each line that is not a gridline.
    lines: Vec<String>,
    /// The colour and the box of all that is drawn but texts, the last on top.
    marks: Vec<(String, (f64, f64, f64, f64))>,
}

impl Drawn {
    fn text(&self, start: &str) -> &Text {
        self.texts.iter().find(|t| t.text.starts_with(start)).unwrap_or_else(|| panic!("{start} in {:?}", self.texts))
    }

    /// The colour that shows at a point where no letter is.
    pub(super) fn at(&self, x: f64, y: f64) -> &str {
        let there = |&(x0, y0, w, h): &(f64, f64, f64, f64)| (x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y);
        self.marks.iter().rev().find(|(_, mark)| there(mark)).map_or("#ffffff", |(color, _)| color)
    }
}

pub(super) fn drawn(cmds: Vec<DrawCmd>, corner: (f64, f64)) -> Drawn {
    let mut out = Drawn::default();
    let (mut fill, mut stroke, mut font) = (String::new(), String::new(), String::new());
    let (mut width, mut pen, mut path) = (1.0, (0.0, 0.0), Vec::new());
    for cmd in cmds {
        match cmd {
            DrawCmd::SetLineWidth(w) => width = w,
            DrawCmd::BeginPath => path.clear(),
            DrawCmd::MoveTo { x, y } => pen = (x - corner.0, y - corner.1),
            DrawCmd::LineTo { x, y } => {
                let (x, y) = (x - corner.0, y - corner.1);
                path.push((pen.0.min(x), pen.1.min(y), (pen.0 - x).abs(), (pen.1 - y).abs()));
                pen = (x, y);
            }
            DrawCmd::Rect { x, y, w, h } => {
                let (x, y) = (x - corner.0, y - corner.1);
                path.extend([(x, y, w, 0.0), (x, y + h, w, 0.0), (x, y, 0.0, h), (x + w, y, 0.0, h)]);
            }
            DrawCmd::Stroke => {
                let line = |&(x, y, w, h): &(f64, f64, f64, f64)| {
                    let (across, down) = if h > w { (width, 0.0) } else { (0.0, width) };
                    (stroke.clone(), (x - across / 2.0, y - down / 2.0, w + across, h + down))
                };
                out.marks.extend(path.iter().map(line));
            }
            DrawCmd::FillRect { x, y, w, h } => out.marks.push((fill.clone(), (x - corner.0, y - corner.1, w, h))),
            _ => {}
        }
        match cmd {
            DrawCmd::SetFillStyle(s) => fill = s,
            DrawCmd::SetStrokeStyle(s) => stroke = s,
            DrawCmd::SetFont(s) => font = s,
            // Left of the corner and above it are the headings.
            DrawCmd::FillText { text, x, y } if x > corner.0 && y > corner.1 => {
                out.texts.push(Text { text, font: font.clone(), color: fill.clone(), x: x - corner.0, y: y - corner.1 });
            }
            DrawCmd::FillRect { x, y, w, h } => out.fills.push((fill.clone(), (x - corner.0, y - corner.1, w, h))),
            DrawCmd::Stroke if stroke != "#d4d4d4" => out.lines.push(stroke.clone()),
            _ => {}
        }
    }
    out
}

/// Calibri and Arial, both with the letters of Arimo.
fn fonts() -> FontCache {
    let mut fc = calibri_font_cache();
    let arimo = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/Arimo-Regular.ttf")).expect("a test font");
    fc.insert("Arial", arimo, 400, false).expect("insert Arimo as Arial");
    fc
}

pub(super) fn open(styles: &str, sheet: &str) -> SmlRenderer {
    let styles = format!(r#"<styleSheet xmlns="{NS}">{styles}</styleSheet>"#);
    let sheet = format!(r#"<worksheet xmlns="{NS}">{sheet}</worksheet>"#);
    SmlRenderer::from_xlsx(build_xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", &styles),
        ("xl/sharedStrings.xml", &sst(&["plain", &"overflowing ".repeat(8)])),
        ("xl/worksheets/sheet1.xml", &sheet),
    ]))
    .expect("from_xlsx")
}

/// The first sheet on the grid, and its first page on paper.
pub(super) fn views(r: &SmlRenderer, fc: &FontCache) -> [Drawn; 2] {
    let page = &r.paginate_all(fc)[0];
    let corner = grid::gutter_dims(page);
    let (on_grid, on_paper) = (RecordingPainter::new(), RecordingPainter::new());
    r.paint_grid_into(&on_grid, 0, 0.0, 0.0, 1200.0, 600.0, 1.0, fc, &HashMap::new(), None, None, None).expect("grid");
    render::paint_sheet_page(&on_paper, page, 0.0, 0.0, 816.0, 1056.0, fc, &HashMap::new(), &HashMap::new(), None)
        .expect("paper");
    [drawn(on_grid.take(), corner), drawn(on_paper.take(), corner)]
}

/// Style lists with `xfs` for `cellXfs`: font 0 is Calibri 11, font 1 Arial 14 in
/// bold red, fill 2 yellow, and border 1 a thin blue box.
fn styles(xfs: &str) -> String {
    let blue = ["left", "right", "top", "bottom"].map(|s| format!(r#"<{s} style="thin"><color rgb="FF0000FF"/></{s}>"#)).concat();
    format!(
        r#"<fonts><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="14"/><color rgb="FFFF0000"/><name val="Arial"/></font></fonts><fills><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills><borders><border/><border>{blue}</border></borders><cellStyleXfs><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs>{xfs}</cellXfs>"#
    )
}

const RICH: &str = r#"numFmtId="2" fontId="1" fillId="2" borderId="1""#;

#[test]
fn a_cell_that_names_no_format_has_the_first_one() {
    let fc = fonts();
    let row = r#"<row r="1"><c r="A1"><v>5</v></c><c r="B1"/><c r="D1" s="0"><v>5</v></c><c r="E1" s="1"><v>5</v></c></row>"#;
    let r = open(
        &styles(&format!(r#"<xf {RICH}><alignment horizontal="left" vertical="top"/></xf><xf/>"#)),
        &format!("<sheetData>{row}</sheetData>"),
    );
    for view in views(&r, &fc) {
        let fives: Vec<_> = view.texts.iter().filter(|t| t.text.starts_with('5')).collect();
        let [unnamed, named, plain] = fives[..] else { panic!("three numbers: {fives:?}") };
        assert_eq!(unnamed.text, "5.00");
        assert!(unnamed.font.contains(r#"bold 14pt "Arial""#), "{}", unnamed.font);
        assert_eq!((unnamed.color.as_str(), unnamed.x), ("#FF0000", 3.0));
        assert_eq!(*named, Text { x: unnamed.x + 183.0, ..unnamed.clone() }, "as the cell with s=\"0\"");
        assert_eq!((plain.text.as_str(), plain.color.as_str()), ("5", "#000000"), "the second format names nothing");
        assert!(plain.font.contains("normal 11pt"), "{}", plain.font);
        let colors = [0, 1, 2, 3, 4].map(|column| view.at(61.0 * f64::from(column) + 40.0, 3.0));
        assert_eq!(colors, ["#FFFF00", "#FFFF00", "#FFFF00", "#FFFF00", "#ffffff"], "the empty ones too, written or not");
        assert_eq!(view.at(61.5, 10.0), "#0000FF");
    }
    let any_case = SearchOpts { case_sensitive: false, whole_word: false, workbook: false };
    assert_eq!(r.search_sheet(0, "5.00", any_case, &fc).len(), 2, "a search finds what is shown");
    let copy = r.extract_cell_range(0, CellRange { r0: 1, c0: 1, r1: 1, c1: 5 }, &fc).expect("a copy");
    let copied: Vec<_> = copy.rows[0].iter().map(|c| &*c.display).collect();
    assert_eq!(copied, ["5.00", "", "", "5.00", "5"], "and a copy has it");
}

/// §18.8.45: what a format names counts, whether its `apply*` flags say so, say
/// the opposite or are not there.
#[test]
fn a_format_counts_without_its_flags() {
    let fc = calibri_font_cache();
    let all = |v: u8| ["NumberFormat", "Font", "Fill", "Border", "Alignment"].map(|part| format!(r#" apply{part}="{v}""#)).concat();
    let xf = |flags: &str| format!(r#"<xf {RICH} xfId="0"{flags}><alignment horizontal="center"/></xf>"#);
    let cells: String = ["A", "B", "C"].iter().enumerate().map(|(s, c)| format!(r#"<c r="{c}1" s="{}"><v>5</v></c>"#, s + 1)).collect();
    let r = open(
        &styles(&["<xf/>".into(), xf(""), xf(&all(0)), xf(&all(1))].concat()),
        &format!(r#"<sheetData><row r="1">{cells}</row></sheetData>"#),
    );
    for view in views(&r, &fc) {
        let fives: Vec<_> = view.texts.iter().filter(|t| t.text == "5.00").collect();
        assert_eq!(fives.len(), 3);
        for (i, five) in fives.iter().enumerate() {
            assert_eq!(**five, Text { x: fives[0].x + 61.0 * i as f64, ..fives[0].clone() });
        }
        assert!(fives[0].x > 10.0, "in the middle of its cell");
        assert_eq!(view.fills.iter().filter(|(color, _)| color == "#FFFF00").count(), 3);
        assert_eq!(view.lines.len(), 12);
    }
}

#[test]
fn text_and_borders_without_a_colour_are_black() {
    let fc = calibri_font_cache();
    let colors = ["", r#"<color auto="1"/>"#, r#"<color indexed="64"/>"#];
    let list = |record: &dyn Fn(&str) -> String| colors.iter().map(|c| record(c)).collect::<String>();
    let xfs = [0, 1, 2].map(|i| format!(r#"<xf fontId="{i}" borderId="{i}"/>"#)).concat();
    let cells = [0, 1, 2].map(|i| format!(r#"<c r="{}1" s="{}" t="s"><v>0</v></c>"#, ["A", "C", "E"][i], i + 1)).concat();
    let r = open(
        &format!(
            r#"<fonts>{}</fonts><borders>{}<border/></borders><cellXfs><xf borderId="3"/>{xfs}</cellXfs>"#,
            list(&|c| format!(r#"<font><sz val="11"/>{c}<name val="Calibri"/></font>"#)),
            list(&|c| format!(r#"<border><bottom style="thin">{c}</bottom></border>"#)),
        ),
        &format!(r#"<sheetData><row r="1">{cells}</row></sheetData>"#),
    );
    for view in views(&r, &fc) {
        let texts: Vec<_> = view.texts.iter().filter(|t| t.text == "plain").map(|t| t.color.as_str()).collect();
        assert_eq!(texts, ["#000000"; 3]);
        assert_eq!(view.lines, ["#000000"; 3]);
    }
}

/// §18.8.22: a font that names no size or face has those of the Normal style.
#[test]
fn a_font_leaves_to_the_normal_style_what_it_does_not_say() {
    let r = open(
        r#"<fonts><font><b/></font><font><sz val="8"/><name val="Arial"/></font><font><i/><sz val="5000"/></font></fonts><cellStyleXfs><xf fontId="1"/></cellStyleXfs><cellXfs><xf fontId="0"/><xf fontId="2"/></cellXfs><cellStyles><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>"#,
        r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1" s="1"><v>7777</v></c></row></sheetData>"#,
    );
    for view in views(&r, &fonts()) {
        assert!(view.texts.iter().any(|t| t.text == "1" && t.font.starts_with(r#"normal bold 8pt "Arial""#)), "{:?}", view.texts);
        let odd = view.text("7777");
        assert!(odd.font.starts_with(r#"italic normal 8pt "Arial""#), "{}", odd.font);
    }
    assert_eq!(r.font_families(), ["Arial"]);
}

/// How far a line of Calibri 11 goes above its baseline and below it.
fn line(fc: &FontCache) -> (f64, f64) {
    let FontMetrics { ascent, descent, line_gap } = font_metrics(fc.resolve("Calibri", 400, false).expect("a font"), 11.0);
    (ascent + line_gap, descent)
}

#[test]
fn text_stands_at_the_foot_of_its_cell_unless_the_format_says_otherwise() {
    let xfs: String = ["", "bottom", "center", "top", "justify", "distributed"]
        .iter()
        .map(|v| if v.is_empty() { "<xf/>".to_string() } else { format!(r#"<xf><alignment vertical="{v}"/></xf>"#) })
        .collect();
    let cells: String = (0..6).map(|s| format!(r#"<c r="{}1" s="{s}"><v>1{s}</v></c>"#, grid::col_letters(s + 1))).collect();
    let r = open(
        &styles(&xfs),
        &format!(
            r#"<sheetData><row r="1" ht="45" customHeight="1">{cells}</row><row r="2" ht="45"><c r="A2" s="2" t="s"><v>1</v></c></row><row r="3" ht="7.5"><c r="A3"><v>33</v></c></row><row r="4"><c r="A4"><v>66</v></c></row><row r="5"/></sheetData><mergeCells><mergeCell ref="A4:A5"/></mergeCells>"#
        ),
    );
    let loaded = calibri_font_cache();
    let (above, below) = line(&loaded);
    for view in views(&r, &loaded) {
        let y = |text: &str| view.text(text).y;
        let close = |a: f64, b: f64, what: &str| assert!((a - b).abs() < 0.01, "{what}: {a} and not {b}");
        close(y("10"), 60.0 - below, "no word on it");
        close(y("11"), 60.0 - below, "bottom");
        close(y("12"), (60.0 - above - below) / 2.0 + above, "center");
        close(y("33"), 125.0 + (above - below) / 2.0, "a row too low for its text");
        for top in ["13", "14", "15"] {
            close(y(top), above, "top, and spread over the height");
        }
        close(y("overflowing"), 60.0 + (60.0 - above - below) / 2.0 + above, "a text that goes on over empty cells");
        close(y("66"), 130.0 + 40.0 - below, "a merged cell, to its last row");
    }
    // The same order while no font is loaded, inside the cell.
    for view in views(&r, &FontCache::new()) {
        let [top, middle, bottom] = ["13", "12", "10"].map(|t| view.text(t).y);
        assert!(8.0 < top && top < middle && middle < bottom && bottom < 60.0, "{top} {middle} {bottom}");
    }
}

/// What stands beside a text that runs over it keeps its fill and its borders.
/// Only the gridlines are not drawn there.
#[test]
fn text_over_the_next_cells_leaves_them_their_fill() {
    let fc = calibri_font_cache();
    // A yellow cell, and one with a blue box.
    let xfs = r#"<xf/><xf fillId="2"/><xf borderId="1"/><xf><alignment horizontal="right"/></xf>"#;
    let long = |at: &str, s: u8| format!(r#"<c r="{at}" s="{s}" t="s"><v>1</v></c>"#);
    let rows = format!(
        r#"<row r="1">{}<c r="B1" s="1"/><c r="D1" s="2"/><c r="M1" s="1"/></row><row r="2">{}</row><row r="3"><c r="L3" s="1"/>{}</row>"#,
        long("A1", 0),
        long("A2", 1),
        long("M3", 3)
    );
    let r = open(&styles(xfs), &format!("<sheetData>{rows}</sheetData>"));
    for view in views(&r, &fc) {
        let column = |c: f64| 61.0 * c;
        // In the middle of a row, between its two gridlines.
        let [first, second, third] = [10.0, 30.0, 50.0];
        assert_eq!(view.at(column(1.0) + 0.5, first), "#FFFF00", "where the filled cell begins");
        assert_eq!(view.at(column(1.5), first), "#FFFF00", "in the filled cell");
        assert_eq!(view.at(column(3.0) + 0.5, first), "#0000FF", "the border of an empty cell");
        assert_eq!(view.at(column(6.0) + 0.5, first), "#ffffff", "the gridline under the text");
        assert_eq!(view.at(column(6.0), 20.5), "#d4d4d4", "the gridline below the text");
        assert_eq!(view.at(column(11.0) + 0.5, first), "#d4d4d4", "the gridline after the text");
        assert_eq!(view.at(column(0.5), second), "#FFFF00", "a filled cell with a long text");
        assert_eq!(view.at(column(1.5), second), "#ffffff", "keeps its colour to itself");
        assert_eq!(view.at(column(11.5), third), "#FFFF00", "text that runs to the left");
    }
}
