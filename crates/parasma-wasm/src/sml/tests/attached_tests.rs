//! What lies on a sheet by its legacy drawing: which shapes of it show, where, with what in them,
//! and whether paper has them too.

use std::collections::HashMap;

use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::opc::OpcPackage;
use crate::sml::attached::MAX_ATTACHED;
use crate::sml::objects::Common;
use crate::sml::{render, SmlRenderer};
use crate::test_clock::processor_seconds;

use super::note_tests::{at, file, notes_on, notes_part, opened, sheet, threads_part, Sheet, COMMENTS, THREADS};
use super::object_tests::{grid_cmds, marks, Mark, COL, ROW};
use super::shape_text_tests::fonts;
use super::tab_tests::{rel, rels};

const LEGACY: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/vmlDrawing";
pub(super) const PARTS: &[(&str, &str)] = &[(COMMENTS, "xl/comments1.xml"), (LEGACY, "xl/drawings/vmlDrawing1.vml")];
pub(super) const DRAWING: &str = r#"<legacyDrawing r:id="rId2"/>"#;
/// The shape type of a text box, whose outline is that of its frame.
const BOX: &str = r#"<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/></v:shapetype>"#;

pub(super) fn legacy(shapes: &str) -> String {
    format!(r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel"><o:shapelayout v:ext="edit"/>{BOX}{shapes}</xml>"#)
}

/// A text box with the data `data`, filled with `fill`.
fn text_box(fill: &str, data: &str) -> String {
    format!(r##"<v:shape id="_x0000_s1025" type="#_x0000_t202" style="position:absolute;visibility:visible" fillcolor="{fill}" stroked="f"><v:textbox inset="4px,3px,0,0"/><x:ClientData {data}</x:ClientData></v:shape>"##)
}

/// The box of the note at a row and a column, both from 0: `size` columns and rows large, and one
/// row below its cell.
fn note_box(fill: &str, (row, col): (i64, i64), size: (i64, i64), more: &str) -> String {
    let (right, foot) = (col + size.0, row + 1 + size.1);
    let anchor = format!("{col}, 5, {}, 2, {right}, 5, {foot}, 2", row + 1);
    text_box(fill, &format!(r#"ObjectType="Note">{more}<x:Anchor>{anchor}</x:Anchor><x:Row>{row}</x:Row><x:Column>{col}</x:Column>"#))
}

/// A sheet that has a legacy drawing, with `rest` after its cells.
fn with_drawing(rest: &str) -> Sheet<'static> {
    ("", sheet("", &format!("{rest}{DRAWING}")), PARTS)
}

/// A sheet with notes on `cells` and the legacy drawing `shapes`.
fn book(cells: &str, rest: &str, shapes: &str) -> SmlRenderer {
    noted(&notes_on(cells), rest, shapes)
}

fn noted(notes: &str, rest: &str, shapes: &str) -> SmlRenderer {
    opened(&[with_drawing(rest)], &[("xl/comments1.xml", notes), ("xl/drawings/vmlDrawing1.vml", &legacy(shapes))])
}

/// What is painted on the grid but for the marks of the cells, and the words in it.
fn on_grid(r: &mut SmlRenderer) -> (Vec<Mark>, Vec<String>) {
    let (cmds, corner) = grid_cmds(r, (0.0, 0.0), (1200.0, 900.0), &fonts());
    // The shape of a picture and the line around one are drawn as rectangles, and not as paths.
    let mut paths = Vec::new();
    for cmd in &cmds {
        match *cmd {
            DrawCmd::FillRect { x, y, w, h } if x > corner.0 && y > corner.1 => paths.extend([DrawCmd::BeginPath, DrawCmd::Rect { x, y, w, h }, DrawCmd::Fill]),
            DrawCmd::StrokeRect { x, y, w, h } => paths.extend([DrawCmd::BeginPath, DrawCmd::Rect { x, y, w, h }, DrawCmd::Stroke]),
            _ => paths.push(cmd.clone()),
        }
    }
    let seen = marks(&paths, corner).into_iter().filter(|(what, _)| !["fill #ff0000", "fill #7f4ab5"].contains(&&**what));
    (seen.collect(), words(&cmds))
}

/// The words but for the numbers and letters of the headings and the cells.
fn words(cmds: &[DrawCmd]) -> Vec<String> {
    let texts = cmds.iter().filter_map(|cmd| if let DrawCmd::FillText { text, .. } = cmd { Some(text.trim()) } else { None });
    texts.filter(|text| text.chars().any(char::is_lowercase)).map(str::to_string).collect()
}

fn boxed(fill: &str, (row, col): (i64, i64), (cols, rows): (i64, i64)) -> Mark {
    (format!("fill {fill}"), [col * COL + 5, (row + 1) * ROW + 2, cols * COL, rows * ROW])
}

#[test]
fn a_note_that_always_shows_lies_on_the_sheet() {
    let shapes = [
        note_box("#ffffe1", (1, 1), (3, 4), "<x:Visible/>"),
        note_box("#00ff00", (1, 5), (2, 2), ""),
        note_box("#00ff00", (1, 5), (2, 2), "<x:Visible>False</x:Visible>"),
        note_box("#e1ffff", (8, 1), (2, 2), "<x:Visible>True</x:Visible>"),
    ];
    let mut r = book("B2 F2 B9", "", &shapes.concat());
    let (seen, texts) = on_grid(&mut r);
    assert_eq!(seen, [boxed("#ffffe1", (1, 1), (3, 4)), boxed("#e1ffff", (8, 1), (2, 2))]);
    assert_eq!(texts, ["on", "on"], "and the cells that they are on");
    // The box under the pointer would say the same once more.
    let under = |cell| at(&r, 0, (0.0, 0.0), cell).map(|(ids, _)| ids);
    assert_eq!((under("B2"), under("F2"), under("B9")), (None, Some(1..2), None));
}

#[test]
fn its_text_has_its_fonts_and_stands_where_the_file_says() {
    let runs = r#"<r><rPr><b/><sz val="9"/><color rgb="FF112233"/><rFont val="Own"/></rPr><t>ann:</t></r><r><rPr><sz val="9"/><rFont val="Own"/></rPr><t xml:space="preserve">&#10;a &lt;b&gt; c</t></r>"#;
    let notes = notes_part("<author>ann</author>", &format!(r#"<comment ref="B2" authorId="0"><text>{runs}</text></comment>"#));
    let texts = |more: &str| -> Vec<(String, String, String, i64, i64)> {
        let shape = note_box("#ffffe1", (1, 1), (3, 4), &format!("<x:Visible/>{more}"));
        let mut r = noted(&notes, "", &shape);
        assert!(r.font_families().iter().any(|name| name == "Own"), "it is asked for with the fonts of cells");
        let (cmds, corner) = grid_cmds(&mut r, (0.0, 0.0), (1200.0, 900.0), &fonts());
        let (mut font, mut color) = (String::new(), String::new());
        let mut found = Vec::new();
        for cmd in cmds {
            match cmd {
                DrawCmd::SetFont(now) => font = now,
                DrawCmd::SetFillStyle(now) => color = now,
                DrawCmd::FillText { text, x, y } if font.contains("Own") => {
                    found.push((text.trim().to_string(), font.clone(), color.clone(), (x - corner.0) as i64, (y - corner.1) as i64));
                }
                _ => {}
            }
        }
        found
    };
    let plain = texts("");
    let said: Vec<_> = plain.iter().map(|(text, ..)| &**text).collect();
    assert_eq!(said, ["ann:", "a", "<b>", "c"]);
    assert!(plain[0].1.contains("bold") && !plain[1].1.contains("bold"), "{plain:?}");
    assert_eq!((&*plain[0].2, &*plain[1].2), ("#112233", "#000000"));
    let left = COL + 5 + 4;
    assert_eq!((plain[0].3, plain[1].3), (left, left), "each line begins at the left inset");
    let top = 2 * ROW + 2 + 3;
    assert!((top + 6..top + 14).contains(&plain[0].4) && plain[1].4 > plain[0].4 + 8, "{plain:?}");
    // Held in the middle and at the foot, which is 80 px below the top and has no inset.
    let held = texts("<x:TextHAlign>Center</x:TextHAlign><x:TextVAlign>Bottom</x:TextVAlign>");
    assert!(held[0].3 > left + 50, "{held:?}");
    assert!((2 * ROW + 2 + 80 - 8..2 * ROW + 2 + 80).contains(&held[3].4), "{held:?}");
}

#[test]
fn paper_has_a_note_only_if_the_sheet_says_so() {
    let shape = note_box("#ffffe1", (1, 1), (3, 4), "<x:Visible/>");
    let printed = |setup: &str| {
        let r = book("B2 F2", setup, &shape);
        let fc = fonts();
        let rec = RecordingPainter::new();
        render::paint_sheet_page(&rec, &r.paginate_all(&fc)[0], 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
        words(&rec.take()).len()
    };
    assert_eq!(printed(r#"<pageSetup cellComments="asDisplayed"/>"#), 1);
    assert_eq!(printed(r#"<pageSetup cellComments="atEnd"/>"#), 0);
    assert_eq!(printed(r#"<pageSetup orientation="portrait"/>"#), 0);
    assert_eq!(printed(""), 0);
}

/// What the box has no room for is cut off, and is not laid out either.
#[test]
fn a_long_note_ends_at_the_foot_of_its_box() {
    let long = "word ".repeat(6_000);
    let notes = |text: &str| notes_part("", &format!(r#"<comment ref="B2" authorId="0"><text><t>{text}</t></text></comment>"#));
    for text in [long.clone(), long.replace(' ', "\n")] {
        let shape = note_box("#ffffe1", (1, 1), (3, 4), "<x:Visible/>");
        let mut r = noted(&notes(&text), "", &shape);
        let (cmds, (left, top)) = grid_cmds(&mut r, (0.0, 0.0), (1200.0, 900.0), &fonts());
        let cut = cmds.windows(2).any(|cmds| match cmds {
            [DrawCmd::Rect { x, y, w, h }, DrawCmd::Clip] => [x - left, y - top, *w, *h].map(|px| px.round() as i64) == boxed("", (1, 1), (3, 4)).1,
            _ => false,
        });
        assert!(cut, "cut at the box");
        let foot = top + (2 * ROW + 2 + 4 * ROW) as f64;
        let baselines: Vec<f64> = cmds.iter().filter_map(|cmd| if let DrawCmd::FillText { text, y, .. } = cmd { text.contains("word").then_some(*y) } else { None }).collect();
        let last = baselines.iter().copied().fold(0.0, f64::max);
        assert!(last > foot - 20.0 && last < foot + 20.0, "it fills the box and no more: {last} of {foot}");
        assert!(baselines.len() < 60, "{} words", baselines.len());
    }
}

#[test]
fn what_cannot_be_read_is_left_out_alone() {
    let show = "<x:Visible/>";
    let shapes = [
        r##"<v:rect id="logo" fillcolor="#00ff00"/>"##.to_string(),
        r##"<v:shape id="no_data" type="#_x0000_t202" fillcolor="#00ff00"><v:textbox/></v:shape>"##.to_string(),
        note_box("#010101", (30, 1), (2, 2), show), // a cell without a note
        text_box("#020202", r#"ObjectType="Note"><x:Visible/><x:Anchor>1, 2, 3</x:Anchor><x:Row>1</x:Row><x:Column>1</x:Column>"#),
        text_box("#030303", r#"ObjectType="Note"><x:Visible/><x:Anchor>-1,0,2,0,5,0,9,0</x:Anchor><x:Row>1</x:Row><x:Column>1</x:Column>"#),
        text_box("#040404", r#"ObjectType="Note"><x:Visible/><x:Anchor>1,0,2,0,5,0,9,0</x:Anchor><x:Row>x</x:Row>"#),
        note_box("#ffffe1", (1, 1), (3, 4), show).replace(r#"<v:textbox inset="4px,3px,0,0"/>"#, "<v:textbox>one<br>two</v:textbox>"),
        note_box("#050505", (1, 1), (3, 4), show), // the note has a box already
    ];
    let mut r = book("B2 F2", "", &shapes.concat());
    assert_eq!(on_grid(&mut r).0, [boxed("#ffffe1", (1, 1), (3, 4))]);
}

#[test]
fn a_box_belongs_to_the_note_of_a_merged_region() {
    let merged = r#"<mergeCells count="1"><mergeCell ref="B2:C3"/></mergeCells>"#;
    let mut r = book("C3", merged, &note_box("#ffffe1", (2, 2), (3, 4), "<x:Visible/>"));
    assert_eq!(on_grid(&mut r).0, [boxed("#ffffe1", (2, 2), (3, 4))]);
    assert_eq!(at(&r, 0, (0.0, 0.0), "B2"), None);
}

/// The note that goes with a thread is for programs that know none.
#[test]
fn a_thread_has_no_box() {
    let parts: Vec<_> = PARTS.iter().copied().chain([(THREADS, "xl/threadedComments/threadedComment1.xml")]).collect();
    let threads = threads_part(r#"<threadedComment ref="B2" personId="{1}" id="{a}"><text>right?</text></threadedComment>"#);
    let drawing = legacy(&note_box("#ffffe1", (1, 1), (3, 4), "<x:Visible/>"));
    let sheet: Sheet = ("", sheet("", DRAWING), &parts);
    let mut r = opened(&[sheet], &[("xl/comments1.xml", &notes_on("B2")), ("xl/threadedComments/threadedComment1.xml", &threads), ("xl/drawings/vmlDrawing1.vml", &drawing)]);
    assert_eq!(on_grid(&mut r).0, []);
    assert!(at(&r, 0, (0.0, 0.0), "B2").is_some());
}

// ─── Embedded objects and ActiveX controls ───────────────────────────────────

/// A shape that shows the picture `picture` of its drawing, from C3 on, two columns and rows large.
fn preview(number: u32, picture: &str, style: &str, more: &str) -> String {
    let data = format!(r#"ObjectType="Pict">{more}<x:Anchor>2, 0, 2, 0, 4, 0, 4, 0</x:Anchor>"#);
    format!(
        r##"<v:shape id="_x0000_s{number}" type="#_x0000_t75" style="{style}" filled="t" fillcolor="#eeeeee" stroked="f"><v:imagedata o:relid="{picture}"/><x:ClientData {data}</x:ClientData></v:shape>"##
    )
}

/// A sheet with the legacy drawing `shapes`, whose `rId1` is a picture, `rest` after its cells.
fn with_previews(rest: &str, shapes: &str) -> SmlRenderer {
    let related = rels(&rel("rId1", "image", "../media/image1.emf"));
    let parts = [
        ("xl/comments1.xml", &*notes_on("")),
        ("xl/drawings/vmlDrawing1.vml", &legacy(shapes)),
        ("xl/drawings/_rels/vmlDrawing1.vml.rels", &related),
        ("xl/media/image1.emf", "a picture"),
    ];
    opened(&[with_drawing(rest)], &parts)
}

/// The fill and the picture of a preview: `size` columns and rows from the column and row `at` on,
/// `off` pixels further.
fn shown_at(at: (i64, i64), size: (i64, i64), off: i64) -> [Mark; 2] {
    let place = [at.0 * COL + off, at.1 * ROW + off, size.0 * COL, size.1 * ROW];
    [("fill #eeeeee".into(), place), ("picture".into(), place)]
}

/// Where it lies in EMU goes before where it lies in pixels.
#[test]
fn a_preview_lies_where_the_sheet_says() {
    let shapes = preview(1025, "rId1", "", "");
    assert_eq!(on_grid(&mut with_previews("", &shapes)).0, shown_at((2, 2), (2, 2), 0));
    let point = |name: &str, col: u32, row: u32| {
        format!("<{name}><xdr:col>{col}</xdr:col><xdr:colOff>38100</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>38100</xdr:rowOff></{name}>")
    };
    let anchor = format!("<anchor moveWithCells=\"1\">{}{}</anchor>", point("from", 5, 6), point("to", 8, 7));
    let namespaces = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing""#;
    for (list, name, props) in [("oleObjects", "oleObject", "objectPr"), ("controls", "control", "controlPr")] {
        let listed = |number: u32| {
            let own = format!(r#"<{name} shapeId="{number}" r:id="rId9"><{props} defaultSize="0">{anchor}</{props}></{name}>"#);
            let old = format!(r#"<{name} shapeId="{number}" r:id="rId9"/>"#);
            let choice = format!(r#"<mc:Choice Requires="x14">{own}</mc:Choice><mc:Fallback>{old}</mc:Fallback>"#);
            format!("<{list} {namespaces}><mc:AlternateContent>{choice}</mc:AlternateContent></{list}>")
        };
        assert_eq!(on_grid(&mut with_previews(&listed(1025), &shapes)).0, shown_at((5, 6), (3, 1), 4), "{name}");
        assert_eq!(on_grid(&mut with_previews(&listed(1026), &shapes)).0, shown_at((2, 2), (2, 2), 0), "{name} of another shape");
    }
}

#[test]
fn a_preview_that_hides_or_has_no_picture_does_not_show() {
    let shapes = [
        preview(1025, "rId1", "visibility:hidden", ""),
        preview(1026, "rId7", "", ""),
        preview(1027, "rId1", "", "").replace(r#"<v:imagedata o:relid="rId1"/>"#, ""),
    ];
    assert_eq!(on_grid(&mut with_previews("", &shapes.concat())).0, []);
    let [ground, picture] = shown_at((2, 2), (2, 2), 0);
    let bare = preview(1025, "rId1", "", "").replace(r#"filled="t""#, r#"filled="f""#);
    assert_eq!(on_grid(&mut with_previews("", &bare)).0, [picture.clone()]);
    let line = ("line #0000ff".to_string(), picture.1);
    let framed = preview(1025, "rId1", "", "").replace(r#"stroked="f""#, r##"stroked="t" strokecolor="#0000ff""##);
    assert_eq!(on_grid(&mut with_previews("", &framed)).0, [ground, picture, line], "one line, round the picture");
}

#[test]
fn paper_has_a_preview_unless_it_says_no() {
    let printed = |more: &str| {
        let r = with_previews("", &preview(1025, "rId1", "", more));
        let (fc, rec) = (fonts(), RecordingPainter::new());
        render::paint_sheet_page(&rec, &r.paginate_all(&fc)[0], 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
        rec.take().iter().filter(|cmd| matches!(cmd, DrawCmd::DrawImage { .. })).count()
    };
    assert_eq!(printed(""), 1);
    assert_eq!(printed("<x:PrintObject>False</x:PrintObject>"), 0);
    assert_eq!(printed("<x:PrintObject/>"), 1);
}

/// `rId1` is another picture in each of the two drawings of a sheet.
#[test]
fn the_pictures_of_both_drawings_of_a_sheet_are_apart() {
    let mut r = with_previews("", &(preview(1025, "rId1", "", "") + &preview(1026, "rId1", "", "")));
    let images: Vec<_> = r.take_images().into_iter().map(|(key, image)| (key, image.data.to_vec())).collect();
    assert_eq!(images, [("sml::0::vml/rId1".to_string(), b"a picture".to_vec())], "read once");
}

// ─── Files that are made to do harm ──────────────────────────────────────────

/// Each case would take minutes if the rest of the part were read again for each shape in it.
#[test]
fn a_part_with_very_many_shapes_takes_little_time() {
    let started = processor_seconds();
    let open = [r#"<v:shapetype id="a">"#, r#"<v:shape id="b">"#, r#"<x:ClientData ObjectType="Note">"#];
    // The elements of a part do not nest so deep, but its end tags can have other names.
    let shapes: String = open.iter().map(|tag| format!("{tag}</x>").repeat(100_000)).collect();
    let mut r = book("B2", "", &format!("{shapes}{}", note_box("#ffffe1", (1, 1), (3, 4), "<x:Visible/>")));
    assert_eq!(on_grid(&mut r).0, []);
    let took = processor_seconds() - started;
    assert!(took < 20.0, "{took} s");
}

#[test]
fn a_workbook_has_only_so_many_shapes() {
    let many = MAX_ATTACHED * 2 / 3;
    let cells: String = (1..=many).map(|row| format!("A{row} ")).collect();
    let shapes: String = (0..many as i64).map(|row| note_box("#ffffe1", (row, 0), (1, 1), "<x:Visible/>")).collect();
    let r = opened(&[with_drawing(""), with_drawing(""), with_drawing("")], &[("xl/comments1.xml", &notes_on(&cells)), ("xl/drawings/vmlDrawing1.vml", &legacy(&shapes))]);
    let count = |sheet: &str| r.drawings.get(sheet).map_or(0, |objects| objects.len());
    assert_eq!(["S1", "S2", "S3"].map(count), [many, MAX_ATTACHED - many, 0]);
}

/// The first sheet's reading of a drawing is free, and each other one counts.
#[test]
fn a_drawing_of_many_sheets_is_read_only_so_often() {
    let sheets = [with_drawing(""), with_drawing(""), with_drawing(""), with_drawing("")];
    let (notes, drawing) = (notes_on("B2"), legacy(&note_box("#ffffe1", (1, 1), (3, 4), "<x:Visible/>")));
    let whole = file(&sheets, &[("xl/comments1.xml", &notes), ("xl/drawings/vmlDrawing1.vml", &drawing)]);
    let sheets_with_a_box = |most: usize| {
        let mut r = opened(&sheets, &[("xl/comments1.xml", &notes)]);
        assert!(r.drawings.is_empty(), "the drawing is not in the file");
        r.read_attached(&mut OpcPackage::open(&whole).expect("a package"), &Common::new("", &Default::default()), most);
        r.drawings.len()
    };
    assert_eq!(sheets_with_a_box(usize::MAX), 4);
    assert_eq!(sheets_with_a_box(0), 2);
}
