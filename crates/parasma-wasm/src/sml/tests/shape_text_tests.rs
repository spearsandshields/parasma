//! The text in the shapes of a sheet: what is read, how it looks, where it stands, and how
//! much of it.

use std::rc::Rc;

use crate::engine::displaylist::{landed, transform_at_each_cmd, DrawCmd};
use crate::engine::fonts::FontCache;
use crate::engine::units::EMU_PER_PX;
use crate::sml::objects::{Placed, PlacedShape, MAX_LETTERS_IN_VIEW, MAX_LETTERS_LAID};
use crate::sml::shape_text::MAX_LETTERS;
use crate::sml::SmlRenderer;

use super::object_tests::{between, cells, drawn, emu_box, grid_cmds, marks, paper_cmds, point, shape, solid, COL, RECT, ROW};

/// Arimo under the names that these sheets use.
pub(super) fn fonts() -> FontCache {
    let mut fc = super::calibri_font_cache();
    let arimo = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/Arimo-Regular.ttf")).expect("test font");
    for name in ["Minor", "Major", "List", "Own", "East"] {
        for weight in [400, 700] {
            fc.insert(name, arimo.clone(), weight, false).expect("insert Arimo");
        }
    }
    fc
}

pub(super) fn text_body(body: &str, list: &str, paragraphs: &str) -> String {
    format!("<xdr:txBody><a:bodyPr {body}/><a:lstStyle>{list}</a:lstStyle>{paragraphs}</xdr:txBody>")
}

pub(super) fn run(props: &str, text: &str) -> String {
    format!("<a:r><a:rPr {props}/><a:t>{text}</a:t></a:r>")
}

/// A paragraph for each of `lines`.
pub(super) fn paragraphs(lines: &[&str]) -> String {
    lines.iter().map(|line| format!("<a:p>{}</a:p>", run("", line))).collect()
}

/// A shape without a fill that holds `text`, a `xdr:txBody`.
pub(super) fn holds(text: &str) -> String {
    shape(RECT, text)
}

/// A letter group as one sees it: where its baseline begins and the way it goes, whole
/// pixels from the corner of the sheet, and its look.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    text: String,
    font: String,
    color: String,
    at: (f64, f64),
    way: (i64, i64),
}

/// All letters in `cmds`, but for the numbers in the cells.
fn letters((cmds, corner): &(Vec<DrawCmd>, (f64, f64))) -> Vec<Seen> {
    let (mut font, mut color) = (String::new(), String::new());
    let mut out = Vec::new();
    for (cmd, m) in transform_at_each_cmd(cmds) {
        match cmd {
            DrawCmd::SetFont(now) => font.clone_from(now),
            DrawCmd::SetFillStyle(now) => color.clone_from(now),
            DrawCmd::FillText { text, x, y } if text.chars().any(char::is_alphabetic) && !text.chars().all(|c| c.is_ascii_uppercase()) => {
                let (from, to) = (landed(&m, (*x, *y)), landed(&m, (x + 1.0, *y)));
                let way = ((to.0 - from.0).round() as i64, (to.1 - from.1).round() as i64);
                out.push(Seen { text: text.clone(), font: font.clone(), color: color.clone(), at: (from.0 - corner.0, from.1 - corner.1), way });
            }
            _ => {}
        }
    }
    out
}

/// The letters of a shape on the grid, in a box of four columns and twenty rows that
/// begins at B2.
fn seen(what: &str) -> Vec<Seen> {
    letters(&grid_cmds(&mut drawn(&cells("Z99"), &between((1, 1), (5, 21), what)), (0.0, 0.0), (1600.0, 900.0), &fonts()))
}

fn one(what: &str) -> Seen {
    let seen = seen(what);
    assert_eq!(seen.len(), 1, "{seen:?}");
    seen[0].clone()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.6
}

const INSETS: (f64, f64) = (9.6, 4.8);
const CORNER: (f64, f64) = (COL as f64, ROW as f64);
const BOX: (f64, f64) = (4.0 * COL as f64, 20.0 * ROW as f64);

// ─── What is read, and its look ──────────────────────────────────────────────

/// The run, the list style, the style of the shape and the theme, in this order.
#[test]
fn a_text_takes_its_look_from_the_nearest_that_names_it() {
    let list = format!(r#"<a:lvl1pPr><a:defRPr sz="2000" b="1">{}<a:latin typeface="List"/></a:defRPr></a:lvl1pPr>"#, solid("00aa00"));
    let own = format!(r#"<a:p><a:r><a:rPr sz="1500" b="0">{}<a:latin typeface="Own"/></a:rPr><a:t>word</a:t></a:r></a:p>"#, solid("aa0000"));
    let style = |index: &str| {
        let none = ["lnRef", "fillRef", "effectRef"].map(|name| format!(r#"<a:{name} idx="0"/>"#)).concat();
        format!(r#"<xdr:style>{none}<a:fontRef idx="{index}"><a:schemeClr val="accent2"/></a:fontRef></xdr:style>"#)
    };
    let plain = paragraphs(&["word"]);
    let looks = |shape: &str, size: f64, bold: bool, face: &str, color: &str| {
        let seen = one(shape);
        assert!(seen.font.contains(&format!(" {size}pt ")) && seen.font.contains(face), "{seen:?}: {face} in {size}");
        assert_eq!(seen.font.contains("bold") || seen.font.contains("700"), bold, "{seen:?}");
        assert_eq!(seen.color.to_lowercase(), color, "{seen:?}");
    };
    looks(&holds(&format!("{}{}", style("minor"), text_body("", &list, &own))), 15.0, false, "Own", "#aa0000");
    looks(&holds(&format!("{}{}", style("minor"), text_body("", &list, &plain))), 20.0, true, "List", "#00aa00");
    looks(&holds(&format!("{}{}", style("minor"), text_body("", "", &plain))), 11.0, false, "Minor", "#ed7d31");
    looks(&holds(&format!("{}{}", style("major"), text_body("", "", &plain))), 11.0, false, "Major", "#ed7d31");
    looks(&holds(&text_body("", "", &plain)), 11.0, false, "Minor", "#000000");
}

#[test]
fn a_text_has_its_breaks_fields_blanks_and_letters() {
    let line = |text: &str| run("", text);
    let paragraphs = [
        format!("<a:p>{}<a:br/>{}</a:p>", line("one"), line("two")),
        r#"<a:p><a:endParaRPr sz="3000"/></a:p>"#.to_string(),
        format!(r#"<a:p>{}<a:fld id="{{0}}" type="TxLink"><a:rPr/><a:t>of the cell</a:t></a:fld></a:p>"#, line("Fish &amp; chips ")),
    ];
    let seen = seen(&holds(&text_body("", "", &paragraphs.concat())));
    let mut lines: Vec<(f64, String)> = Vec::new();
    for word in &seen {
        match lines.last_mut() {
            Some((y, line)) if near(*y, word.at.1) => line.push_str(&word.text),
            _ => lines.push((word.at.1, word.text.clone())),
        }
    }
    assert_eq!(lines.iter().map(|(_, line)| line.as_str()).collect::<Vec<_>>(), ["one", "two", "Fish chips of the cell"]);
    let (step, over_blank) = (lines[1].0 - lines[0].0, lines[2].0 - lines[1].0);
    assert!(near(over_blank, step * (1.0 + 30.0 / 11.0)), "the blank line is as high as its 30 points: {step} {over_blank}");
}

/// A text that ends in a break has a line more, and so stands higher over its foot.
#[test]
fn the_line_after_the_last_break_counts() {
    let at_foot = |end: &str| one(&holds(&text_body(r#"anchor="b""#, "", &format!("<a:p>{}{end}</a:p>", run("", "one"))))).at.1;
    let line = seen(&holds(&text_body("", "", &paragraphs(&["one", "two"])))).iter().map(|word| word.at.1).reduce(|first, second| second - first);
    assert!(near(at_foot("") - at_foot("<a:br/>"), line.expect("two lines")));
}

#[test]
fn lines_are_drawn_under_and_through_a_text() {
    let lines = |props: &str| {
        let shape = holds(&text_body("", "", &format!("<a:p>{}</a:p>", run(props, "two words"))));
        let (cmds, corner) = grid_cmds(&mut drawn(&cells("A1"), &between((1, 1), (5, 21), &shape)), (0.0, 0.0), (900.0, 600.0), &fonts());
        let ends = cmds.iter().filter_map(|cmd| match cmd {
            DrawCmd::FillRect { x, y, w, h } if *h == 1.0 && *x > corner.0 + CORNER.0 && *w > 20.0 && *w < 100.0 => Some((*y - corner.1, *w)),
            _ => None,
        });
        ends.collect::<Vec<_>>()
    };
    let baseline = one(&holds(&text_body("", "", &paragraphs(&["words"])))).at.1;
    assert!(lines("").is_empty() && lines(r#"u="none" strike="noStrike""#).is_empty());
    let under = lines(r#"u="sng""#);
    assert!(under.len() == 1 && under[0].0 > baseline && under[0].0 < baseline + 5.0, "one line, without a seam between the words: {under:?}");
    assert!(lines(r#"u="dbl""#).len() == 2 && lines(r#"strike="dblStrike""#).len() == 2);
    let through = lines(r#"strike="sngStrike""#);
    assert!(through.len() == 1 && through[0].0 < baseline && through[0].0 > baseline - 10.0, "{through:?}");
}

/// The fonts are asked for before the sheet is laid out, those of groups too.
#[test]
fn the_fonts_of_a_text_are_asked_for() {
    let own = format!(r#"<a:p><a:r><a:rPr><a:latin typeface="Own"/></a:rPr><a:t>word</a:t></a:r></a:p>"#);
    let asked = |shape: &str| {
        let group = format!("<xdr:grpSp><xdr:grpSpPr/>{shape}</xdr:grpSp>");
        let names = drawn(&cells("A1"), &between((1, 1), (2, 2), &group)).font_families();
        names.into_iter().filter(|name| name != "Calibri").collect::<Vec<_>>()
    };
    let text = |paragraphs: &str| holds(&text_body("", "", paragraphs));
    assert_eq!(asked(&text(&own)), ["Own"]);
    assert_eq!(asked(&text(&paragraphs(&["word"]))), ["Minor"]);
    assert_eq!(asked(&text(&paragraphs(&["\u{6587}\u{5b57}"]))), ["East", "Minor"]);
    // The last one is for an Arabic letter that the theme's face does not have.
    assert_eq!(asked(&text(&paragraphs(&["\u{645}"]))), ["Complex", "Minor", "Noto Sans Arabic"]);
    assert!(asked(&holds("")).is_empty() && asked(&text(&paragraphs(&[" "]))).is_empty(), "nothing to see, nothing to ask for");
}

#[test]
fn a_text_that_cannot_be_read_leaves_its_shape() {
    let broken = shape(&format!("{RECT}{}", solid("ff0000")), r#"<xdr:txBody><a:bodyPr lIns="wide"/><a:p><a:r><a:t>word</a:t></a:r></a:p></xdr:txBody>"#);
    let anchors = [between((1, 1), (3, 3), &broken), between((5, 5), (8, 8), &holds(&text_body("", "", &paragraphs(&["next"]))))].concat();
    let cmds = grid_cmds(&mut drawn(&cells("Z99"), &anchors), (0.0, 0.0), (900.0, 600.0), &fonts());
    assert!(cmds.0.contains(&DrawCmd::SetFillStyle("#ff0000".into())), "the shape is there");
    assert!(letters(&cmds).iter().any(|word| word.text == "next"), "and so is the next one");
}

// ─── Where it stands ─────────────────────────────────────────────────────────

/// It begins inside the insets, and is held by its top, its middle or its foot. In a box
/// that is too low for it, it runs over there.
#[test]
fn a_text_is_held_by_its_top_middle_or_foot_even_where_it_runs_over() {
    let lines = ["one", "two", "three", "four"];
    let baselines = |anchor: &str, rows: u32| {
        let shape = holds(&text_body(&format!(r#"anchor="{anchor}""#), "", &paragraphs(&lines)));
        let seen = letters(&grid_cmds(&mut drawn(&cells("Z99"), &between((1, 10), (5, 10 + rows), &shape)), (0.0, 0.0), (900.0, 900.0), &fonts()));
        assert!(seen.iter().all(|word| near(word.at.0, CORNER.0 + INSETS.0)), "{seen:?}");
        assert_eq!(seen.len(), 4);
        (seen[0].at.1 - 10.0 * ROW as f64, seen[3].at.1 - 10.0 * ROW as f64)
    };
    let (first, last) = baselines("t", 20);
    assert!(first > INSETS.1 && first < 20.0, "{first}");
    assert_eq!(baselines("t", 1), (first, last), "over the foot");
    let high = |rows: u32| f64::from(rows) * ROW as f64;
    let (low_first, low_last) = baselines("b", 1);
    let (_, foot) = baselines("b", 20);
    assert!(near(high(20) - foot, high(1) - low_last) && low_first < 0.0, "over the top: {low_first} {low_last}");
    let middle = |(first, last): (f64, f64), rows| (first + last - high(rows)) / 2.0;
    let low = baselines("ctr", 1);
    assert!(near(middle(baselines("ctr", 20), 20), middle(low, 1)), "over both ends");
    assert!(low.0 < 0.0 && low.1 > high(1), "{low:?}");
}

/// A box that is to fit its text is as large as in the file.
#[test]
fn a_box_does_not_grow_with_its_text() {
    let text = format!("<xdr:txBody><a:bodyPr><a:spAutoFit/></a:bodyPr>{}</xdr:txBody>", paragraphs(&["one", "two", "three"]));
    let (cmds, corner) = grid_cmds(&mut drawn(&cells("Z99"), &between((1, 1), (3, 2), &shape(&format!("{RECT}{}", solid("ff0000")), &text))), (0.0, 0.0), (900.0, 600.0), &fonts());
    assert_eq!(marks(&cmds, corner), [("fill #ff0000".to_string(), [COL, ROW, 2 * COL, ROW])], "it ends where its anchor does");
    assert!(letters(&(cmds, corner)).last().is_some_and(|word| word.at.1 > 3.0 * ROW as f64));
}

/// Vertical text has the insets of the shape: 40 px at its left, 20 at its top.
#[test]
fn vertical_text_keeps_the_insets_of_its_shape() {
    let emu = |px: i64| px * EMU_PER_PX as i64;
    let text = |vert: &str| holds(&text_body(&format!(r#"vert="{vert}" lIns="{}" tIns="{}" rIns="0" bIns="0""#, emu(40), emu(20)), "", &paragraphs(&["word"])));
    let level = one(&text("horz"));
    let (ascent, right, foot) = (level.at.1 - CORNER.1 - 20.0, CORNER.0 + BOX.0, CORNER.1 + BOX.1);
    assert!(level.way == (1, 0) && near(level.at.0, CORNER.0 + 40.0));
    let down = one(&text("vert"));
    assert!(down.way == (0, 1) && near(down.at.0, right - ascent) && near(down.at.1, CORNER.1 + 20.0), "{down:?}");
    let up = one(&text("vert270"));
    assert!(up.way == (0, -1) && near(up.at.0, CORNER.0 + 40.0 + ascent) && near(up.at.1, foot), "{up:?}");
    assert_eq!(one(&text("eaVert")), down);
}

/// `wordArtVert` (§20.1.10.83): letters below each other, in lines that go from left to right,
/// and `wordArtVertRtl`: from right to left. The East Asian letters of `eaVert` stand as well.
#[test]
fn letters_of_vertical_text_stand_upright() {
    let text = |vert: &str, lines: &[&str]| seen(&holds(&text_body(&format!(r#"vert="{vert}" lIns="0" tIns="0" rIns="0" bIns="0""#), "", &paragraphs(lines))));
    for (vert, is_right) in [("wordArtVert", false), ("wordArtVertRtl", true)] {
        let seen = text(vert, &["nun", "u"]);
        assert_eq!(seen.iter().map(|letter| &letter.text[..]).collect::<String>(), "nunu");
        assert!(seen.iter().all(|letter| letter.way == (1, 0)), "{seen:?}");
        let [a, b, c, next] = [0, 1, 2, 3].map(|n| seen[n].at);
        assert!(near(a.0, b.0) && near(b.0, c.0) && near(b.1 - a.1, c.1 - b.1) && b.1 > a.1 + 10.0, "{seen:?}");
        assert!(near(next.1, a.1) && (next.0 < a.0) == is_right, "{seen:?}");
        let side = if is_right { CORNER.0 + BOX.0 } else { CORNER.0 };
        assert!((a.0 - side).abs() < 25.0 && a.1 > CORNER.1 && a.1 < CORNER.1 + 20.0, "{seen:?}");
    }
    let ways = |vert: &str| text(vert, &["\u{6587}a"]).iter().map(|letter| letter.way).collect::<Vec<_>>();
    assert_eq!([ways("eaVert"), ways("mongolianVert")], [[(0, 1), (1, 0)], [(0, 1), (1, 0)]]);
}

/// A turned shape turns its text, but not one that is upright: that begins at the corner
/// of the box that one sees.
#[test]
fn upright_text_stands_in_a_turned_shape() {
    let text = |turn: i64, body: &str| {
        let props = format!(r#"<a:xfrm rot="{}">{}</a:xfrm>{RECT}"#, turn * 60_000, emu_box(0, 0, 10, 10));
        one(&shape(&props, &text_body(body, "", &paragraphs(&["word"]))))
    };
    let level = text(0, "");
    let turned = text(90, "");
    assert!(turned.way == (0, 1) && near(turned.at.0, CORNER.0 + BOX.0 - (level.at.1 - CORNER.1)) && near(turned.at.1, CORNER.1 + INSETS.0), "{turned:?}");
    let same = |a: &Seen, b: &Seen| a.way == b.way && near(a.at.0, b.at.0) && near(a.at.1, b.at.1);
    assert!(same(&text(90, r#"upright="1""#), &level));
    assert!(same(&text(180, r#"upright="1""#), &level));
    let down = text(0, r#"vert="vert""#);
    assert!(same(&text(90, r#"upright="1" vert="vert""#), &down), "it goes down as it does in a level shape");
}

#[test]
fn a_flipped_shape_does_not_mirror_its_text() {
    let text = |flip: &str| one(&shape(&format!(r#"<a:xfrm {flip}>{}</a:xfrm>{RECT}"#, emu_box(0, 0, 10, 10)), &text_body("", "", &paragraphs(&["word"]))));
    assert_eq!(text(r#"flipH="1""#), text(""));
    assert_eq!(text(r#"flipV="1""#).way, (-1, 0), "it is on its head");
}

/// Where an outline has its own rectangle for a text (§20.1.9.22), the text stands in it,
/// and goes where the turned or mirrored outline has it.
#[test]
fn a_text_stands_in_the_rectangle_of_its_outline() {
    let (w, h) = BOX;
    let preset = |name: &str, adj: &str| format!(r#"<a:prstGeom prst="{name}"><a:avLst>{adj}</a:avLst></a:prstGeom>"#);
    let one_in = |geometry: &str, body: &str, xfrm: &str| {
        let props = format!("<a:xfrm {xfrm}>{}</a:xfrm>{geometry}", emu_box(0, 0, 10, 10));
        one(&shape(&props, &text_body(body, "", &paragraphs(&["word"]))))
    };
    let moves = |geometry: &str, body: &str, xfrm: &str, want: (f64, f64)| {
        let (from, to) = (one_in(RECT, body, xfrm), one_in(geometry, body, xfrm));
        assert_eq!(from.way, to.way);
        let by = (to.at.0 - from.at.0, to.at.1 - from.at.1);
        assert!(near(by.0, want.0) && near(by.1, want.1), "{geometry} {body} {xfrm}: {by:?}, not {want:?}");
    };
    let corner = (1.0 - 0.5f64.sqrt()) / 2.0;
    let (x, y) = (corner * w, corner * h);
    let oval = preset("ellipse", "");
    moves(&oval, "", "", (x, y));
    moves(&oval, r#"anchor="ctr""#, "", (x, 0.0));
    moves(&oval, r#"anchor="b""#, "", (x, -y));
    moves(&oval, r#"vert="vert""#, "", (-x, y));
    moves(&oval, r#"vert="vert270""#, "", (x, -y));
    moves(&preset("rightArrow", ""), "", "", (0.0, h / 4.0));
    moves(&preset("rightArrow", r#"<a:gd name="adj1" fmla="val 80000"/>"#), "", "", (0.0, h / 10.0));
    let triangle = preset("rtTriangle", "");
    moves(&triangle, "", "", (w / 12.0, h * 7.0 / 12.0));
    moves(&triangle, r#"vert="vert""#, "", (-w * 5.0 / 12.0, h * 7.0 / 12.0));
    moves(&triangle, "", r#"flipH="1""#, (w * 5.0 / 12.0, h * 7.0 / 12.0));
    moves(&triangle, "", r#"flipV="1""#, (-w * 5.0 / 12.0, -h * 7.0 / 12.0));
    // A quarter turn puts the right angle at the top left.
    moves(&triangle, "", r#"rot="5400000""#, (-w * 7.0 / 12.0, h / 12.0));
    moves(&triangle, r#"upright="1""#, r#"rot="5400000""#, (w / 12.0, h / 12.0));
    let path = r#"<a:pathLst><a:path><a:moveTo><a:pt x="l" y="b"/></a:moveTo><a:lnTo><a:pt x="r" y="t"/></a:lnTo></a:path></a:pathLst>"#;
    let custom = |rect: &str| format!(r#"<a:custGeom><a:gdLst><a:gd name="x" fmla="*/ w 1 4"/></a:gdLst>{rect}{path}</a:custGeom>"#);
    moves(&custom(r#"<a:rect l="x" t="vc" r="r" b="b"/>"#), "", "", (w / 4.0, h / 2.0));
    moves(&custom(r#"<a:rect l="r" t="b" r="l" b="t"/>"#), "", "", (0.0, 0.0));
}

/// Insets that are wider than the rectangle in an outline do not let the text run out of
/// it in one line. Text that goes down has its room between the top and the foot.
#[test]
fn a_text_without_width_in_its_outline_still_wraps() {
    let oval = r#"<a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>"#;
    let wide = |px: f64| (px * 0.45 * EMU_PER_PX) as i64;
    for (body, along) in [
        (format!(r#"lIns="{0}" rIns="{0}""#, wide(BOX.0)), (1, 0)),
        (format!(r#"vert="vert" tIns="{0}" bIns="{0}""#, wide(BOX.1)), (0, 1)),
    ] {
        let seen = seen(&shape(oval, &text_body(&body, "", &paragraphs(&["nun nun"]))));
        assert_eq!(seen.iter().map(|letter| &letter.text[..]).collect::<String>(), "nunnun", "{body}: {seen:?}");
        assert!(seen.iter().all(|letter| letter.way == along), "{body}: {seen:?}");
        let ahead = |letter: &Seen| if along == (1, 0) { letter.at.0 } else { letter.at.1 };
        assert!(seen.len() == 6 && seen.iter().all(|letter| near(ahead(letter), ahead(&seen[0]))), "each on its own line, {body}: {seen:?}");
    }
}

/// A shape on a sheet has its columns as one on a slide has, and is not cut at its foot where
/// the lines go on beside each other.
#[test]
fn a_text_stands_in_its_columns() {
    let text = paragraphs(&["word"; 30]);
    let seen = seen(&holds(&text_body(r#"numCol="2" spcCol="95250" vertOverflow="clip""#, "", &text)));
    assert_eq!(seen.len(), 30);
    let (first, last) = (&seen[0].at, &seen[29].at);
    assert!(near(last.0 - first.0, (BOX.0 - 2.0 * INSETS.0 + 10.0) / 2.0), "{first:?} {last:?}");
    assert!(seen.iter().all(|word| word.at.1 < CORNER.1 + BOX.1), "{last:?}");
    assert!(seen.iter().any(|word| near(word.at.0, last.0) && near(word.at.1, first.1)), "{seen:?}");
}

/// `anchorCtr` centres the lines as one block, and `algn` each of them.
#[test]
fn a_block_of_lines_is_centred() {
    let lefts = |body: &str| seen(&holds(&text_body(body, "", &paragraphs(&["a", "longer"])))).iter().map(|word| word.at.0).collect::<Vec<_>>();
    let (from, to) = (lefts(""), lefts(r#"anchorCtr="1""#));
    assert!(near(from[0], from[1]) && near(to[0], to[1]), "{from:?} {to:?}");
    let longest = one(&holds(&text_body("", "", &format!(r#"<a:p><a:pPr algn="ctr"/>{}</a:p>"#, run("", "longer")))));
    assert!(near(to[1], longest.at.0) && to[1] > from[1] + 50.0);
}

/// A text is cut where the file says so, and only on that side.
#[test]
fn a_text_is_cut_at_its_box_if_the_file_says_so() {
    let clips = |body: &str, lines: &[&str]| {
        let shape = holds(&text_body(body, "", &paragraphs(lines)));
        let (cmds, corner) = grid_cmds(&mut drawn(&cells("A1"), &between((1, 1), (3, 3), &shape)), (0.0, 0.0), (900.0, 600.0), &fonts());
        let boxes = cmds.windows(2).filter_map(|pair| match pair {
            [DrawCmd::Rect { x, y, w, h }, DrawCmd::Clip] => Some([x - corner.0, y - corner.1, *w, *h]),
            _ => None,
        });
        // The first ones are the view itself.
        boxes.filter(|at| at[2] != 900.0 && at[3] != 600.0).collect::<Vec<_>>()
    };
    let high = ["one", "two", "three"];
    let (cuts_x, cuts_y) = (r#"horzOverflow="clip""#, r#"vertOverflow="clip""#);
    assert!(clips("", &high).is_empty() && clips(cuts_x, &high).is_empty());
    assert!(clips(cuts_y, &["one"]).is_empty(), "nothing of it is cut off");
    let [[x, y, w, h]] = clips(cuts_y, &high)[..] else { panic!("one cut") };
    assert!(near(y, CORNER.1) && near(h, 2.0 * ROW as f64), "{y} {h}");
    assert!(x < CORNER.0 && w > 2.0 * COL as f64, "it is free to the sides");
    let wide = ["averyverylongwordthatdoesnotfitatall"];
    assert!(clips(cuts_x, &wide).is_empty(), "it is broken and fits");
    let [[x, y, w, h]] = clips(&format!(r#"{cuts_x} wrap="none""#), &wide)[..] else { panic!("one cut") };
    assert!(near(x, CORNER.0) && near(w, 2.0 * COL as f64) && y < CORNER.1 && h > 2.0 * ROW as f64);
}

/// A text that runs over its shape shows where the shape does not, on the next page too.
#[test]
fn a_text_shows_as_far_as_it_reaches() {
    let anchors = between((1, 1), (2, 2), &holds(&text_body(r#"wrap="none""#, "", &paragraphs(&["a text that is much longer than its shape is wide"]))));
    let mut r = drawn(&cells("Z99"), &anchors);
    let mut shows = |x: f64| !letters(&grid_cmds(&mut r, (x, 0.0), (300.0, 300.0), &fonts())).is_empty();
    assert!(shows(0.0) && shows(200.0) && !shows(500.0));

    let columns = (816 - 40) / COL as u32;
    let anchors = between((columns - 1, 1), (columns, 2), &holds(&text_body(r#"wrap="none""#, "", &paragraphs(&["a text that is much longer than its shape is wide"]))));
    let pages = paper_cmds(&cells("Z30"), &anchors, &fonts());
    assert!(pages.len() > 1 && pages[..2].iter().all(|page| !letters(page).is_empty()));
}

// ─── How much of it ──────────────────────────────────────────────────────────

/// A shape with one word and blanks up to `count` letters.
fn long(count: usize) -> String {
    holds(&text_body("", "", &paragraphs(&[&format!("w{}", "\u{a0}".repeat(count - 1))])))
}

fn placed(r: &SmlRenderer, fc: &FontCache, which: usize) -> Rc<PlacedShape> {
    match &r.ensure_geom(0, fc).expect("geometry").geom.objects[which].what {
        Placed::Shape(shape) => shape.clone(),
        _ => panic!("a shape"),
    }
}

#[test]
fn a_text_has_at_most_so_many_letters() {
    let shown = |text: String| seen(&holds(&text_body(r#"wrap="none""#, "", &paragraphs(&[&text])))).iter().map(|word| word.text.chars().count()).sum::<usize>();
    assert_eq!(shown("\u{e4}".repeat(MAX_LETTERS)), MAX_LETTERS);
    assert_eq!(shown("\u{e4}".repeat(MAX_LETTERS + 1)), MAX_LETTERS);
    // Its lines count too.
    let lines = format!("<a:p>{}{}</a:p>", "<a:br/>".repeat(MAX_LETTERS), run("", "after"));
    assert!(seen(&holds(&text_body("", "", &format!("{}{lines}", paragraphs(&["before"]))))).iter().all(|word| word.text == "before"));
}

/// Those of the topmost shapes.
#[test]
fn a_view_draws_at_most_so_many_letters() {
    let fit = MAX_LETTERS_IN_VIEW / MAX_LETTERS;
    let anchors: String = (0..fit as u32 + 2).map(|n| between((1 + n, 1), (2 + n, 2), &long(MAX_LETTERS))).collect();
    let words = letters(&grid_cmds(&mut drawn(&cells("Z99"), &anchors), (0.0, 0.0), (900.0, 600.0), &fonts()));
    let lefts: Vec<_> = words.iter().map(|word| ((word.at.0 - INSETS.0) / COL as f64).round() as usize).collect();
    assert_eq!(lefts, [3, 4], "the lowest two have none");
}

/// Two frames show one text, which was laid out once.
#[test]
fn a_text_is_laid_out_once() {
    let r = drawn(&cells("Z99"), &between((1, 1), (5, 21), &holds(&text_body("", "", &paragraphs(&["word"])))));
    let fc = fonts();
    let text = || placed(&r, &fc, 0).text(&fc).expect("a text");
    assert!(Rc::ptr_eq(&text(), &text()));
}

/// Beyond a million letters all are dropped, and those that show are laid out again.
#[test]
fn only_so_many_letters_stay_laid_out() {
    let count = MAX_LETTERS_LAID / MAX_LETTERS + 1;
    let anchors: String = (0..count as u32).map(|n| between((1, 1 + 60 * n), (3, 3 + 60 * n), &long(MAX_LETTERS))).collect();
    let mut r = drawn(&cells("A9999"), &anchors);
    let fc = fonts();
    let first = Rc::downgrade(&placed(&r, &fc, 0).text(&fc).expect("a text"));
    let before = letters(&grid_cmds(&mut r, (0.0, 0.0), (400.0, 400.0), &fc));
    for n in 1..count {
        assert!(first.upgrade().is_some(), "{n} texts are kept");
        placed(&r, &fc, n).text(&fc).expect("a text");
    }
    assert!(first.upgrade().is_none(), "the memory is free");
    assert_eq!(letters(&grid_cmds(&mut r, (0.0, 0.0), (400.0, 400.0), &fc)), before);
}

/// The text of a shape begins where its anchor does, if that is in the middle of a cell.
#[test]
fn a_text_moves_with_its_shape() {
    let what = holds(&text_body("", "", &paragraphs(&["word"])));
    let anchor = format!("<xdr:oneCellAnchor>{}<xdr:ext cx=\"952500\" cy=\"476250\"/>{what}<xdr:clientData/></xdr:oneCellAnchor>", point("from", (3, 7, 5, 3)));
    let seen = letters(&grid_cmds(&mut drawn(&cells("Z99"), &anchor), (0.0, 0.0), (900.0, 600.0), &fonts()));
    assert!(near(seen[0].at.0, 3.0 * COL as f64 + 7.0 + INSETS.0), "{seen:?}");
}
