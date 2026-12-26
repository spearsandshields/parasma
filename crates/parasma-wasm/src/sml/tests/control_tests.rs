//! What a reader sees of the form controls of a sheet: their captions, the state that the file
//! has, and the cells that a list shows.

use std::collections::HashMap;

use crate::engine::displaylist::{landed, transform_at_each_cmd, DrawCmd, RecordingPainter};
use crate::engine::fonts::FontCache;
use crate::engine::paint::on_pixels;
use crate::sml::attached::MAX_ITEMS;
use crate::sml::controls::{BUTTON, CHOSEN, LINE, PAPER, SIGN, THUMB};
use crate::sml::{render, SmlRenderer};
use crate::SearchOpts;
use crate::test_clock::processor_seconds;

use super::attached_tests::{legacy, DRAWING, PARTS};
use super::note_tests::{notes_on, opened, sheet};
use super::object_tests::{grid_cmds, COL, ROW};
use super::shape_text_tests::fonts;

/// Where [`control`] is, from C3 on, and its size.
const AT: (f64, f64) = ((2 * COL) as f64, (2 * ROW) as f64);
const WIDE: f64 = (2 * COL) as f64;
const HIGH: f64 = (4 * ROW) as f64;

/// A control of the kind `kind` with `data`, 2 columns and 4 rows large.
fn control(kind: &str, data: &str, caption: &str) -> String {
    sized(kind, data, caption, "4, 0, 6, 0")
}

fn sized(kind: &str, data: &str, caption: &str, to: &str) -> String {
    format!(
        r##"<v:shape id="_x0000_s1025" type="#_x0000_t202" style="" filled="t" fillcolor="#eeeeee" strokecolor="#0000ff"><v:textbox>{caption}</v:textbox><x:ClientData ObjectType="{kind}"><x:Anchor>2, 0, 2, 0, {to}</x:Anchor>{data}</x:ClientData></v:shape>"##
    )
}

/// A workbook with the controls `shapes` on its first sheet. Its second one is hidden and has
/// `item 1` and so on in `B1:B9`, but for `B4`, which is empty.
fn book(shapes: &str) -> SmlRenderer {
    let row = |n: u32| match n {
        4 => String::new(),
        _ => format!(r#"<row r="{n}"><c r="A{n}"><v>{n}</v></c><c r="B{n}" t="inlineStr"><is><t>item {n}</t></is></c></row>"#),
    };
    let rows: String = (1..=9).map(row).collect();
    let items = sheet("", "").replace("<sheetData>", &format!("<sheetData>{rows}")).replace(r#"<row r="1"><c r="A1"><v>1</v></c></row>"#, "");
    let parts = [("xl/comments1.xml", &*notes_on("")), ("xl/drawings/vmlDrawing1.vml", &legacy(shapes))];
    opened(&[("", sheet("", DRAWING), PARTS), (r#"state="hidden""#, items, &[])], &parts)
}

/// What is drawn in the frame of a control, px from its corner.
#[derive(Default, Debug)]
struct Seen {
    /// Each area and each line: its colour and its box. A line that is no rectangle has its
    /// width too.
    areas: Vec<(String, [f64; 4])>,
    strokes: Vec<(String, f64, [f64; 4])>,
    /// Each piece of text, its font, its colour and where its baseline begins.
    texts: Vec<(String, String, String, (f64, f64))>,
}

impl Seen {
    /// The boxes of that colour.
    fn of(&self, color: &str) -> Vec<[f64; 4]> {
        self.areas.iter().filter(|(own, _)| own == color).map(|&(_, at)| at).collect()
    }

    fn words(&self) -> Vec<&str> {
        self.texts.iter().map(|(text, ..)| text.trim()).filter(|text| !text.is_empty()).collect()
    }

    fn text(&self, text: &str) -> (f64, f64) {
        self.texts.iter().find(|(own, ..)| own.trim() == text).unwrap_or_else(|| panic!("{text} in {:?}", self.texts)).3
    }
}

fn seen(shapes: &str) -> Seen {
    let mut r = book(shapes);
    let (cmds, corner) = grid_cmds(&mut r, (0.0, 0.0), (1200.0, 900.0), &fonts());
    read(&cmds, (corner.0 + AT.0, corner.1 + AT.1))
}

fn read(cmds: &[DrawCmd], corner: (f64, f64)) -> Seen {
    let mut out = Seen::default();
    let (mut fill, mut line, mut font, mut wide) = (String::new(), String::new(), String::new(), 0.0);
    let mut path: Vec<(f64, f64)> = Vec::new();
    let boxed = |path: &[(f64, f64)]| {
        let (x0, x1) = path.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let (y0, y1) = path.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        [x0 - corner.0, y0 - corner.1, x1 - x0, y1 - y0]
    };
    let inside = |[x, y, w, h]: &[f64; 4]| *x >= -1.0 && *y >= -1.0 && x + w <= WIDE + 1.0 && y + h <= HIGH + 1.0;
    let ours = [LINE, SIGN, PAPER, BUTTON, THUMB, CHOSEN, "#eeeeee"];
    for (cmd, m) in transform_at_each_cmd(cmds) {
        let ends = |x: f64, y: f64, w: f64, h: f64| [landed(&m, (x, y)), landed(&m, (x + w, y + h))];
        match cmd {
            DrawCmd::SetFillStyle(now) => fill.clone_from(now),
            DrawCmd::SetStrokeStyle(now) => line.clone_from(now),
            DrawCmd::SetFont(now) => font.clone_from(now),
            DrawCmd::SetLineWidth(now) => wide = *now,
            DrawCmd::BeginPath => path.clear(),
            DrawCmd::MoveTo { x, y } | DrawCmd::LineTo { x, y } => path.push(landed(&m, (*x, *y))),
            DrawCmd::Rect { x, y, w, h } => path.extend(ends(*x, *y, *w, *h)),
            DrawCmd::Arc { x, y, radius, .. } => path.extend(ends(x - radius, y - radius, 2.0 * radius, 2.0 * radius)),
            DrawCmd::Fill => out.areas.push((fill.clone(), boxed(&path))),
            DrawCmd::Stroke => out.strokes.push((line.clone(), wide, boxed(&path))),
            &DrawCmd::FillOnPixels { x0, y0, x1, y1, width, ends } => {
                let (x, y, w, h) = on_pixels(None, x0, y0, x1, y1, width, ends);
                out.areas.push((fill.clone(), [x - corner.0, y - corner.1, w, h]));
            }
            &DrawCmd::FillRect { x, y, w, h } => out.areas.push((fill.clone(), boxed(&ends(x, y, w, h)))),
            DrawCmd::FillText { text, x, y } => {
                let at = landed(&m, (*x, *y));
                let at = (at.0 - corner.0, at.1 - corner.1);
                if inside(&[at.0, at.1, 0.0, 0.0]) {
                    out.texts.push((text.clone(), font.clone(), fill.clone(), at));
                }
            }
            _ => {}
        }
    }
    out.areas.retain(|(color, at)| ours.contains(&&**color) && inside(at));
    out.strokes.retain(|(.., at)| inside(at));
    out
}

/// The four lines of the frame of a box.
fn framed([x, y, w, h]: [f64; 4]) -> [[f64; 4]; 4] {
    [[x, y, 1.0, h], [x + w - 1.0, y, 1.0, h], [x, y, w, 1.0], [x, y + h - 1.0, w, 1.0]]
}

const ALL: [f64; 4] = [0.0, 0.0, WIDE, HIGH];

// ─── Each kind and its state ─────────────────────────────────────────────────

#[test]
fn a_check_box_shows_whether_it_is_checked() {
    let state = |checked: &str| {
        let seen = seen(&control("Checkbox", &format!("{checked}<x:TextVAlign>Center</x:TextVAlign>"), "Paid"));
        let tick = seen.strokes.iter().find(|(color, ..)| color == SIGN).map(|&(.., at)| at);
        let ground = [PAPER, THUMB].map(|color| seen.of(color).len());
        let frame = seen.of(LINE);
        let [x, y, side, _] = frame[2];
        assert_eq!(frame, framed([x, y, side, side]), "a square");
        assert!((y + side / 2.0 - HIGH / 2.0).abs() <= 1.0, "half way down: {frame:?}");
        assert!(seen.text("Paid").0 > x + side, "its caption is on its right");
        assert_eq!(seen.of("#eeeeee"), [ALL], "the fill of its shape");
        if let Some([left, top, w, h]) = tick {
            assert!(left > x && top > y && left + w < x + side && top + h < y + side, "the tick is in its box");
        }
        (tick.is_some(), ground)
    };
    assert_eq!(state(""), (false, [1, 0]));
    assert_eq!(state("<x:Checked>0</x:Checked>"), (false, [1, 0]));
    assert_eq!(state("<x:Checked>1</x:Checked>"), (true, [1, 0]));
    assert_eq!(state("<x:Checked>2</x:Checked>"), (true, [0, 1]), "neither");
}

#[test]
fn an_option_button_has_a_dot_if_it_is_on() {
    let round = |checked: &str| {
        let seen = seen(&control("Radio", checked, "Card"));
        assert!(seen.of(PAPER)[0][0] >= 0.0 && seen.text("Card").0 > seen.of(PAPER)[0][2]);
        seen.of(SIGN).len()
    };
    assert_eq!(["", "<x:Checked>0</x:Checked>", "<x:Checked>1</x:Checked>"].map(round), [0, 0, 1]);
}

#[test]
fn the_caption_of_a_group_box_interrupts_its_line() {
    let across = |caption: &str| {
        let seen = seen(&control("GBox", "", caption));
        assert!(seen.of("#eeeeee").is_empty() && seen.strokes.iter().all(|(color, ..)| color != "#0000ff"), "not the shape");
        let top = seen.of(LINE).into_iter().filter(|&[_, y, _, h]| h == 1.0 && y < HIGH / 2.0).collect::<Vec<_>>();
        (top, seen)
    };
    let (whole, _) = across("");
    assert_eq!(whole.iter().map(|[_, _, w, _]| w).sum::<f64>(), WIDE);
    let (parts, seen) = across("Size");
    let (x, y) = seen.text("Size");
    assert_eq!(parts.len(), 2);
    let [before, after] = [parts[0], parts[1]];
    assert!(before[2] > 0.0 && before[0] + before[2] < x && after[0] > x + 15.0 && after[0] + after[2] >= WIDE, "{parts:?} around {x}");
    assert!((y - 12.0..y).contains(&before[1]), "the line is as high as the letters");
}

#[test]
fn a_drop_down_shows_the_item_that_is_chosen() {
    let shows = |range: &str, sel: &str| {
        let seen = seen(&control("Drop", &format!("<x:FmlaRange>{range}</x:FmlaRange>{sel}<x:Dx>20</x:Dx>"), ""));
        assert_eq!(seen.of(PAPER), [ALL]);
        assert_eq!(seen.of(BUTTON), [[WIDE - 20.0, 0.0, 20.0, HIGH]]);
        let [arrow] = seen.of(SIGN)[..] else { panic!("one arrow") };
        assert!(arrow[2] > arrow[3], "it points down");
        seen.words().join(" ")
    };
    assert_eq!(shows("S2!$B$1:$B$9", "<x:Sel>3</x:Sel>"), "item 3");
    assert_eq!(shows("S2!$B$1:$B$2", "<x:Sel>3</x:Sel>"), "", "not in its range");
    assert_eq!(shows("$A$1:$A$2", "<x:Sel>1</x:Sel>"), "1", "on its own sheet");
    assert_eq!(shows("S2!$B$1:$B$9", "<x:Sel>4</x:Sel>"), "", "an empty cell");
    assert_eq!(shows("S2!$B$1:$B$9", "<x:Sel>0</x:Sel>"), "", "none is chosen");
    assert_eq!(shows("S9!$B$1:$B$9", "<x:Sel>1</x:Sel>"), "");
    assert_eq!(shows("", ""), "");
}

#[test]
fn a_list_shows_its_items_from_where_it_is_scrolled_to() {
    let list = |more: &str| {
        let data = format!("<x:FmlaRange>S2!$B$1:$B$9</x:FmlaRange><x:Min>0</x:Min><x:Max>5</x:Max><x:Page>4</x:Page><x:Dx>16</x:Dx>{more}");
        let seen = seen(&control("List", &data, ""));
        let words: Vec<_> = seen.words().into_iter().map(str::to_string).collect();
        // Which items the marked lines go behind.
        let marked = seen.of(CHOSEN);
        let of_line = |[_, y, _, h]: &[f64; 4]| words.iter().find(|text| (*y..y + h).contains(&seen.text(text).1)).cloned();
        let marked: Vec<_> = marked.iter().map(|at| of_line(at).unwrap_or_default()).collect();
        let [thumb] = seen.of(THUMB)[..] else { panic!("a thumb") };
        assert!(thumb[0] >= WIDE - 16.0);
        (words, marked, thumb[1])
    };
    let (words, marked, at) = list("<x:Val>0</x:Val><x:Sel>2</x:Sel>");
    assert_eq!((words[0].as_str(), marked), ("item 1", vec!["item 2".to_string()]));
    assert!((4..=7).contains(&words.len()), "as many as there is room for: {words:?}");
    let (words, marked, further) = list("<x:Val>2</x:Val><x:Sel>2</x:Sel>");
    assert_eq!(words[..2], ["item 3", "item 5"]);
    assert!(marked.is_empty(), "the chosen one is above the view");
    assert!(further > at, "the thumb is further down");
    let (_, marked, _) = list("<x:Val>3</x:Val><x:Sel>5</x:Sel>");
    assert_eq!(marked, ["item 5"], "below an empty cell");
    let (_, marked, _) = list("<x:Val>0</x:Val><x:Sel>0</x:Sel><x:SelType>Multi</x:SelType><x:MultiSel>1, 3,9</x:MultiSel>");
    assert_eq!(marked, ["item 1", "item 3"]);
    let (_, marked, _) = list("<x:Val>0</x:Val><x:Sel>2</x:Sel><x:SelType>Single</x:SelType><x:MultiSel>1,3</x:MultiSel>");
    assert_eq!(marked, ["item 2"]);
}

#[test]
fn a_spinner_has_two_arrows() {
    let halves = |data: &str| {
        let seen = seen(&control("Spin", data, ""));
        assert_eq!(seen.of(SIGN).len(), 2);
        seen.of(BUTTON)
    };
    assert_eq!(halves("<x:Val>5</x:Val>"), [[0.0, 0.0, WIDE, HIGH / 2.0], [0.0, HIGH / 2.0, WIDE, HIGH / 2.0]]);
    assert_eq!(halves("<x:Horiz/>"), [[0.0, 0.0, WIDE / 2.0, HIGH], [WIDE / 2.0, 0.0, WIDE / 2.0, HIGH]]);
}

#[test]
fn the_thumb_of_a_scroll_bar_is_where_its_value_is() {
    let bar = |value: &str, more: &str| {
        let data = format!("<x:Val>{value}</x:Val><x:Min>10</x:Min><x:Max>110</x:Max><x:Page>100</x:Page>{more}");
        let seen = seen(&control("Scroll", &data, ""));
        let ([thumb], [first, last]) = (&seen.of(THUMB)[..], &seen.of(BUTTON)[..]) else { panic!("a thumb and two arrows") };
        let above = seen.areas.iter().skip_while(|(color, _)| color != THUMB).filter(|(color, _)| color == LINE).map(|&(_, at)| at);
        assert_eq!(above.take(4).collect::<Vec<_>>(), framed(ALL), "its edges go over the thumb");
        [*thumb, *first, *last]
    };
    let [thumb, first, last] = bar("10", "");
    assert_eq!(thumb[1], first[3], "from the arrow on");
    let way = last[1] - first[3];
    assert_eq!(thumb[3], way / 2.0, "a page is as much as the rest");
    let end = |[_, y, _, h]: [f64; 4]| y + h;
    assert_eq!(end(bar("110", "")[0]), last[1], "to the other arrow");
    assert_eq!(bar("60", "")[0][1], first[3] + way / 4.0);
    assert_eq!((bar("-5", ""), end(bar("1e300", "")[0])), (bar("10", ""), last[1]));
    let [thumb, _, last] = bar("110", "<x:Horiz/>");
    assert_eq!((thumb[1], thumb[3], thumb[0] + thumb[2]), (0.0, HIGH, last[0]));
}

// ─── Captions ────────────────────────────────────────────────────────────────

#[test]
fn a_caption_has_the_fonts_and_the_lines_of_its_html() {
    let caption = r##"
      <div style='text-align:left'><font face="Own" size="240" color="#ff0000"><b>Send</b> it
         now</font></div>
      <div><font face="Own" size="160" color="auto">to</font><br/><font face="Own"><u>me &lt;b&gt;</u></font></div>"##;
    for kind in ["Button", "Label"] {
        let seen = seen(&control(kind, "<x:TextHAlign>Center</x:TextHAlign>", caption));
        assert_eq!(seen.words().join(" "), "Send it now to me <b>", "{kind}");
        let look = |text: &str| seen.texts.iter().find(|(own, ..)| own.trim() == text).map(|(_, font, color, _)| (font.clone(), color.clone())).expect("a word");
        let (bold, red) = look("Send");
        assert!(bold.contains("bold") && bold.contains("12pt") && bold.contains("Own") && red == "#ff0000", "{bold} {red}");
        assert!(!look("to").0.contains("bold") && look("to").1 != "#ff0000");
        let [first, second, third] = ["Send", "to", "me"].map(|text| seen.text(text));
        assert!(first.1 < second.1 && second.1 < third.1, "three lines");
        let middle = second.0 + 5.0;
        assert!((middle - WIDE / 2.0).abs() < 6.0, "each in the middle: {second:?}");
        assert_eq!(seen.of("#eeeeee"), [ALL], "on the fill of its shape");
    }
}

#[test]
fn a_caption_is_bold_slanted_underlined_or_struck_out() {
    let looks = |tag: &str| {
        let seen = seen(&control("Label", "", &format!(r#"<font color="{THUMB}"><{tag}>Paid</{tag}></font>"#)));
        let (_, font, color, (_, baseline)) = &seen.texts[0];
        assert_eq!(color, THUMB);
        let lines: Vec<_> = seen.of(THUMB).iter().map(|at| if at[1] > *baseline { "under" } else { "through" }).collect();
        (font.contains("bold"), font.contains("italic"), lines)
    };
    assert_eq!(looks("span"), (false, false, vec![]));
    assert_eq!(looks("b"), (true, false, vec![]));
    assert_eq!(looks("i"), (false, true, vec![]));
    assert_eq!(looks("u"), (false, false, vec!["under"]));
    assert_eq!(looks("s"), (false, false, vec!["through"]));
}

/// Those of a list and of a caption that names none are not in the file.
#[test]
fn the_fonts_of_controls_are_asked_for() {
    let fonts = |shape: &str| book(shape).font_families();
    let has = |fonts: &[String], name: &str| fonts.iter().any(|font| font == name);
    assert!(has(&fonts(&control("Button", "", r#"<font face="Own">Send</font>"#)), "Own"));
    assert!(has(&fonts(&control("Button", "", "Send")), "Tahoma"));
    assert!(has(&fonts(&control("List", "<x:FmlaRange>S2!B1:B9</x:FmlaRange>", "")), "Tahoma"));
    assert!(!has(&fonts(&control("Scroll", "", "")), "Tahoma"));
}

/// As HTML has it, white space at the ends of a line takes no room, and neither does the end of
/// the last line.
#[test]
fn a_caption_lies_where_its_letters_are() {
    for sides in ["", "<x:TextHAlign>Right</x:TextHAlign><x:TextVAlign>Bottom</x:TextVAlign>"] {
        let at = |caption: &str| seen(&control("Checkbox", sides, caption)).text("Paid");
        let captions = ["<div>\n   <font>\n  Paid </font>\n</div>\n", "<div>Paid<b> </b></div>", "<div><font>Paid<br/></font></div>\n"];
        for caption in captions {
            assert_eq!(at(caption), at("Paid"), "{caption}");
        }
    }
}

#[test]
fn a_caption_has_as_many_lines_as_its_html() {
    let below = |caption: &str| {
        let seen = seen(&control("Label", "", caption));
        seen.text("two").1 - seen.text("one").1
    };
    let line = below("<div>one<br/>two</div>");
    assert!(line > 5.0, "{line}");
    let near = |caption: &str, lines: f64| assert!((below(caption) - lines * line).abs() < 0.5, "{caption}");
    near("<div>one</div><div>two</div>", 1.0);
    near("<div>one<br/></div><div>two</div>", 1.0);
    near("<div>one</div>\n<div><br/></div>\n<div>two</div>", 2.0);
    let first = |caption: &str| seen(&control("Label", "<x:TextHAlign>Right</x:TextHAlign>", caption)).text("one").0;
    assert_eq!(first("<div>one </div>\n<div>two</div>"), first("<div>one</div><div>two</div>"), "without the space at its end");
}

#[test]
fn a_caption_is_cut_at_its_control() {
    let seen = seen(&control("Button", "", &"many words ".repeat(3_000)));
    assert!(seen.texts.len() < 60, "{}", seen.texts.len());
}

// ─── Where they show ─────────────────────────────────────────────────────────

#[test]
fn paper_has_a_control_unless_it_says_no() {
    let printed = |more: &str| {
        let r = book(&control("Checkbox", more, "Paid"));
        let (fc, rec): (FontCache, _) = (fonts(), RecordingPainter::new());
        render::paint_sheet_page(&rec, &r.paginate_all(&fc)[0], 0.0, 0.0, 816.0, 1056.0, &fc, &HashMap::new(), &Default::default(), None).expect("paper");
        rec.take().iter().filter(|cmd| matches!(cmd, DrawCmd::FillText { text, .. } if text == "Paid")).count()
    };
    assert_eq!([printed(""), printed("<x:PrintObject/>"), printed("<x:PrintObject>False</x:PrintObject>")], [1, 1, 0]);
}

#[test]
fn a_control_that_hides_does_not_show() {
    let hidden = control("Checkbox", "", "Paid").replace(r#"style="""#, r#"style="visibility:hidden""#);
    let seen = seen(&hidden);
    assert!(seen.areas.is_empty() && seen.words().is_empty(), "{seen:?}");
}

#[test]
fn words_of_a_control_are_found() {
    let r = book(&control("Button", "", "Send it"));
    let find = |needle: &str| r.search_sheet(0, needle, SearchOpts::default(), &fonts()).len();
    assert_eq!((find("send"), find("nothing")), (1, 0));
}

// ─── Files that are made to do harm ──────────────────────────────────────────

#[test]
fn numbers_that_make_no_sense_do_no_harm() {
    let numbers = ["-1", "0", "1e300", "NaN", "inf", "99999999999999999999", "x", ""];
    for kind in ["Checkbox", "Radio", "GBox", "Drop", "List", "Spin", "Scroll", "Button", "Nothing"] {
        for number in numbers {
            let all: String = ["Val", "Min", "Max", "Page", "Dx", "Sel", "MultiSel", "Checked"].map(|name| format!("<x:{name}>{number}</x:{name}>")).concat();
            let data = format!("{all}<x:SelType>Multi</x:SelType><x:FmlaRange>S2!B1:B9</x:FmlaRange>");
            for to in ["4, 0, 6, 0", "2, 1, 2, 1", "2, 3, 2, 40"] {
                let mut r = book(&sized(kind, &data, "Paid", to));
                let (cmds, _) = grid_cmds(&mut r, (0.0, 0.0), (1200.0, 900.0), &fonts());
                for cmd in cmds {
                    if let DrawCmd::FillOnPixels { x0, y0, x1, y1, .. } = cmd {
                        assert!([x0, y0, x1, y1].iter().all(|px| px.is_finite()) && x0 <= x1 && y0 <= y1, "{kind} {number}: {cmd:?}");
                    }
                }
            }
        }
    }
}

/// Every list can name a million cells, and there can be a list for each shape.
#[test]
fn the_lists_of_a_workbook_show_only_so_many_cells() {
    let started = processor_seconds();
    let list = control("List", "<x:FmlaRange>S2!$A$1:$A$1048576</x:FmlaRange><x:Val>0</x:Val>", "");
    let drop = control("Drop", "<x:FmlaRange>S2!$A$1:$A$1048576</x:FmlaRange><x:Sel>1</x:Sel>", "");
    let shown = |lists: usize| {
        let seen = seen(&(list.repeat(lists) + &drop));
        seen.words().iter().filter(|word| **word == "1").count()
    };
    assert_eq!(shown(2), 3);
    assert_eq!(shown(MAX_ITEMS / 100), MAX_ITEMS / 100, "the last one is empty");
    let took = processor_seconds() - started;
    assert!(took < 20.0, "{took} s");
}
