//! Where the letters of a drawing's text stand. No font is loaded for most of these, so a letter
//! is half as wide as its size and an East Asian one as wide as that: at 24 points 16 and 32 px,
//! in lines of 38.4 px.

use super::*;
use crate::engine::displaylist::{DrawCmd, RecordingPainter};
use crate::engine::text_body::{Bullet, Capitals, Height};

const EM: f64 = 32.0;
const LINE: f64 = 1.2 * EM;

fn run(text: &str) -> BodyRun {
    BodyRun { text: text.into(), font_pt: 24.0, line_pt: 24.0, color: "#000000".into(), ..Default::default() }
}

fn paragraph(runs: Vec<BodyRun>) -> BodyParagraph {
    BodyParagraph {
        runs,
        align: ParaAlign::Left,
        bullet: None,
        indent_first_px: 0.0,
        indent_rest_px: 0.0,
        line: Height::Share(1.0),
        before: Height::Px(0.0),
        after: Height::Px(0.0),
        is_rtl: false,
        tabs: Vec::new(),
        tab_every: 96.0,
        font_align: FontAlign::Auto,
    }
}

fn of(text: &str) -> BodyParagraph {
    paragraph(vec![run(text)])
}

/// A box in the corner, in which a text begins at the top.
fn room(w: f64, h: f64) -> Room {
    Room {
        frame: (0.0, 0.0, w, h),
        anchor: VAnchor::Top,
        is_centred: false,
        wrap: WrapMode::Square,
        em_line: Some(1.2),
        keeps_outer: false,
        keeps_top: false,
        foot: f64::INFINITY,
        flow: Flow::default(),
    }
}

/// The text of each line, and where it begins.
fn lines(paragraphs: &[BodyParagraph], room: &Room) -> Vec<(String, f64)> {
    let laid = lay(paragraphs, room, &FontCache::new());
    laid.paragraphs.iter().flat_map(|p| p.lines.iter().map(|line| (p.of.text()[line.bytes()].to_string(), line.ends().0))).collect()
}

fn texts(paragraphs: &[BodyParagraph], room: &Room) -> Vec<String> {
    lines(paragraphs, room).into_iter().map(|line| line.0).collect()
}

/// The top, the height and the baseline of each line.
fn heights(paragraphs: &[BodyParagraph], room: &Room) -> Vec<(f64, f64, f64)> {
    let laid = lay(paragraphs, room, &FontCache::new());
    laid.paragraphs.iter().flat_map(|p| p.lines.iter().map(|line| (line.top, line.height, line.baseline))).map(|(a, b, c)| (px(a), px(b), px(c))).collect()
}

/// Rounded, for what sums leave.
fn px(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// The words that `laid` draws: where, in which font, and what.
fn drawn(laid: &Laid, fonts: &FontCache) -> Vec<(f64, f64, String, String)> {
    let p = RecordingPainter::new();
    Letters::of(laid, fonts).paint(&p, (0.0, 0.0)).unwrap();
    let mut font = String::new();
    let mut words = Vec::new();
    for cmd in p.take() {
        match cmd {
            DrawCmd::SetFont(own) => font = own,
            DrawCmd::FillText { text, x, y } => words.push((px(x), px(y), font.clone(), text)),
            _ => {}
        }
    }
    words
}

// ─── Lines ─────────────────────────────────────────────────────────────────────

/// §21.1.2.2.5: 24 points at 100, 90 and 70 %, then an exact height.
#[test]
fn a_line_is_as_high_as_its_paragraph_says() {
    let one = |line| heights(&[BodyParagraph { line, ..of("one") }], &room(500.0, 500.0))[0];
    let baseline = LINE * 0.8 / 1.2;
    for share in [1.0, 0.9, 0.7] {
        assert_eq!(one(Height::Share(share)), (0.0, px(LINE * share), px(baseline * share)));
    }
    assert_eq!(one(Height::Px(20.0)).1, 20.0);
}

#[test]
fn a_line_is_as_high_as_its_largest_letters() {
    let small = BodyRun { font_pt: 12.0, line_pt: 12.0, ..run("small ") };
    let both = paragraph(vec![small.clone(), run("large")]);
    assert_eq!(heights(&[both.clone()], &room(500.0, 500.0))[0].1, px(LINE));
    assert_eq!(heights(&[both], &room(90.0, 500.0)).iter().map(|line| line.1).collect::<Vec<_>>(), [px(LINE / 2.0), px(LINE)]);
    // A raised letter is smaller, and its line is not.
    let raised = BodyRun { font_pt: 16.0, rise: 10.0, ..run("2") };
    assert_eq!(heights(&[paragraph(vec![raised])], &room(500.0, 500.0))[0].1, px(LINE));
}

#[test]
fn a_line_ends_where_a_word_does() {
    // Ten letters are as wide as the box. The blank after them hangs out of it.
    assert_eq!(texts(&[of("alpha beta gamma")], &room(160.0, 500.0)), ["alpha beta ", "gamma"]);
    assert_eq!(texts(&[of("alpha beta gamma")], &room(159.0, 500.0)), ["alpha ", "beta ", "gamma"]);
    // Between any two East Asian letters, but not before a full stop.
    assert_eq!(texts(&[of("文字内容。")], &room(70.0, 500.0)), ["文字", "内", "容。"]);
    // A word of two runs is one word.
    assert_eq!(texts(&[paragraph(vec![run("alpha be"), run("ta")])], &room(140.0, 500.0)), ["alpha ", "beta"]);
    assert_eq!(texts(&[of("alpha beta gamma")], &Room { wrap: WrapMode::None, ..room(10.0, 500.0) }), ["alpha beta gamma"]);
}

/// §21.1.2.2.1. The lines that nothing stands on are as high as the others.
#[test]
fn a_break_ends_its_line() {
    let blank = BodyRun { font_pt: 12.0, line_pt: 12.0, ..run("") };
    let broken = paragraph(vec![run("one"), run("\u{b}"), run("\u{b}"), run("two"), run("\u{b}"), blank.clone()]);
    assert_eq!(texts(&[broken.clone()], &room(500.0, 500.0)), ["one\u{b}", "\u{b}", "two\u{b}", ""]);
    assert_eq!(heights(&[broken], &room(500.0, 500.0)).iter().map(|line| line.1).collect::<Vec<_>>(), [px(LINE), px(LINE), px(LINE), px(LINE / 2.0)]);
    assert_eq!(heights(&[paragraph(vec![blank]), of("one")], &room(500.0, 500.0))[1].0, px(LINE / 2.0));
}

#[test]
fn a_line_stands_where_its_paragraph_is_held() {
    let at = |align, text: &str| lines(&[BodyParagraph { align, ..of(text) }], &room(200.0, 500.0)).into_iter().map(|line| line.1).collect::<Vec<_>>();
    assert_eq!(at(ParaAlign::Center, "four"), [68.0]);
    assert_eq!(at(ParaAlign::Right, "four"), [136.0]);
    // The blank at the end of a line that goes on does not count.
    assert_eq!(at(ParaAlign::Right, "alpha beta gamma"), [40.0, 120.0]);
    // All lines together: the widest is in the middle.
    let mut centred = Room { is_centred: true, ..room(200.0, 500.0) };
    assert_eq!(lines(&[of("four"), of("fo")], &centred).iter().map(|line| line.1).collect::<Vec<_>>(), [68.0, 68.0]);
    centred.wrap = WrapMode::None;
    assert_eq!(lines(&[of("four and more")], &centred)[0].1, (200.0 - 13.0 * 16.0) / 2.0);
}

/// §21.1.2.2.10 and .9, and `bodyPr@spcFirstLastPara` (§21.1.2.1.1).
#[test]
fn paragraphs_have_their_space_between_them() {
    let spaced = || BodyParagraph { before: Height::Px(10.0), after: Height::Share(0.5), line: Height::Share(0.9), ..of("one") };
    let (line, all) = (0.9 * LINE, [spaced(), spaced()]);
    let tops = |room: &Room| heights(&all, room).iter().map(|line| line.0).collect::<Vec<_>>();
    let between = 10.0 + LINE / 2.0;
    assert_eq!(tops(&room(500.0, 500.0)), [0.0, px(line + between)]);
    assert_eq!(tops(&Room { keeps_outer: true, ..room(500.0, 500.0) }), [10.0, px(10.0 + line + between)]);
    // What is above the first and below the last counts for where the text is held only there.
    let high = 2.0 * line + between;
    assert_eq!(tops(&Room { anchor: VAnchor::Bottom, ..room(500.0, 500.0) })[0], px(500.0 - high));
    assert_eq!(tops(&Room { anchor: VAnchor::Bottom, keeps_outer: true, ..room(500.0, 500.0) })[0], px(500.0 - high - LINE / 2.0));
}

#[test]
fn a_text_that_is_too_high_runs_over_the_ends_that_it_is_not_held_at() {
    let first = |anchor, keeps_top| heights(&[of("one"), of("two")], &Room { anchor, keeps_top, ..room(500.0, 50.0) })[0].0;
    let over = 2.0 * LINE - 50.0;
    assert_eq!([VAnchor::Top, VAnchor::Center, VAnchor::Bottom].map(|anchor| first(anchor, false)), [0.0, px(-over / 2.0), px(-over)]);
    assert_eq!([VAnchor::Center, VAnchor::Bottom].map(|anchor| first(anchor, true)), [0.0, 0.0]);
}

#[test]
fn lines_below_the_foot_are_left_out() {
    let cut = Room { foot: 50.0, ..room(100.0, 20.0) };
    assert_eq!(texts(&[of("one two three four"), of("five")], &cut), ["one ", "two "]);
}

// ─── Bullets and tabs ──────────────────────────────────────────────────────────

/// §21.1.2.2.7: a bullet stands where the first line would begin, and the letters after it where
/// the others do. Where the first line begins further in than those, the bullet stands where
/// they begin.
#[test]
fn a_bullet_stands_before_its_text() {
    let place = |first: f64, rest: f64, mark: &str| {
        let bullet = Bullet { run: run(mark), level: 0, number: None };
        let p = BodyParagraph { bullet: Some(Box::new(bullet)), indent_first_px: first, indent_rest_px: rest, ..of("one two") };
        let fonts = FontCache::new();
        let all = [p];
        let laid = lay(&all, &room(150.0, 500.0), &fonts);
        let words = drawn(&laid, &fonts);
        assert_eq!(words[0].3, mark);
        words.iter().map(|word| word.0).collect::<Vec<_>>()
    };
    assert_eq!(place(20.0, 60.0, "•"), [20.0, 60.0, 60.0]);
    assert_eq!(place(60.0, 20.0, "•"), [20.0, 60.0, 20.0]);
    assert_eq!(place(20.0, 20.0, "•"), [20.0, 36.0, 100.0]);
    // A number that is wider than its place pushes the first line on.
    assert_eq!(place(0.0, 30.0, "100."), [0.0, 64.0, 30.0]);
}

#[test]
fn a_bullet_goes_where_its_line_goes() {
    let bullet = Bullet { run: run("•"), level: 0, number: None };
    let p = [BodyParagraph { bullet: Some(Box::new(bullet)), indent_first_px: 0.0, indent_rest_px: 40.0, align: ParaAlign::Right, ..of("one") }];
    let fonts = FontCache::new();
    let laid = lay(&p, &room(200.0, 500.0), &fonts);
    assert_eq!(drawn(&laid, &fonts).iter().map(|word| word.0).collect::<Vec<_>>(), [112.0, 152.0]);
}

/// §21.1.2.2.13, §21.1.2.2.7: its own stops, then where its other lines begin, then every
/// `tab_every`.
#[test]
fn a_tab_goes_to_the_next_stop() {
    let stops = |p: BodyParagraph| {
        let fonts = FontCache::new();
        let all = [p];
        let laid = lay(&all, &room(300.0, 500.0), &fonts);
        drawn(&laid, &fonts).iter().map(|word| word.0).collect::<Vec<_>>()
    };
    assert_eq!(stops(of("a\tb\tc")), [0.0, 96.0, 192.0]);
    let left = |at| TabStop { at, align: TabAlign::L };
    assert_eq!(stops(BodyParagraph { tabs: vec![left(200.0), left(50.0)], ..of("a\tb\tc") }), [0.0, 50.0, 200.0]);
    assert_eq!(stops(BodyParagraph { indent_rest_px: 30.0, ..of("a\tb\tc") }), [0.0, 30.0, 96.0]);
    assert_eq!(stops(BodyParagraph { tab_every: 40.0, ..of("abc\tb") }), [0.0, 80.0]);
    // Past the end of the line it goes to the next one, unless nothing follows it.
    let fonts = FontCache::new();
    let far = [of("a\t\t\t\tb"), of("a\t\t\t\t")];
    let laid = lay(&far, &room(300.0, 500.0), &fonts);
    assert_eq!(laid.paragraphs.iter().map(|p| p.lines.len()).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(drawn(&laid, &fonts)[1].0, 96.0);
}

/// §20.1.10.80: the text up to the next tab ends at the stop, has its middle there, or its
/// decimal sign.
#[test]
fn a_tab_holds_what_follows_it() {
    use TabAlign::{Ctr, Dec, L, R};
    let words = |text: &str, stops: &[(f64, TabAlign)], wide: f64| {
        let fonts = FontCache::new();
        let tabs = stops.iter().map(|&(at, align)| TabStop { at, align }).collect();
        let all = [BodyParagraph { tabs, ..of(text) }];
        let laid = lay(&all, &room(wide, 500.0), &fonts);
        drawn(&laid, &fonts).iter().map(|word| word.0).collect::<Vec<_>>()
    };
    assert_eq!(words("a\tbcd", &[(100.0, R)], 300.0), [0.0, 52.0]);
    assert_eq!(words("a\tbcd", &[(100.0, Ctr)], 300.0), [0.0, 76.0]);
    // More than one word, and then the next tab.
    assert_eq!(words("a\tb cd\te", &[(100.0, R), (200.0, L)], 300.0), [0.0, 36.0, 68.0, 200.0]);
    // A tab with text that is too long is as narrow as it can be, and one with text that would
    // end after the line ends with it.
    assert_eq!(words("abc\tdefg", &[(60.0, R)], 300.0), [0.0, 48.0]);
    assert_eq!(words("a\tbcd", &[(400.0, R)], 300.0), [0.0, 252.0]);
    // The decimal sign is the last one of the number.
    for (text, before) in [("1.5", 1.0), ("12,75", 2.0), ("1,234.5", 5.0), ("1.234,5", 5.0), ("$12.50 or", 3.0), (".5", 0.0)] {
        assert_eq!(words(&format!("a\t{text}"), &[(150.0, Dec)], 300.0)[1], 150.0 - 16.0 * before, "{text}");
    }
    // What has none ends at the stop.
    for text in ["12", "1,234", "1.234.567", "abc", "a.b", "12."] {
        assert_eq!(words(&format!("a\t{text}"), &[(200.0, Dec)], 300.0)[1], 200.0 - 16.0 * text.len() as f64, "{text}");
    }
    // A point on a word that a tab moved is on that word.
    let all = [BodyParagraph { tabs: vec![TabStop { at: 100.0, align: R }], ..of("a\tbcd") }];
    let fonts = FontCache::new();
    let laid = lay(&all, &room(300.0, 500.0), &fonts);
    assert_eq!([53.0, 70.0, 99.0].map(|x| laid.byte_at((x, 10.0), &fonts)), [(0, 2), (0, 3), (0, 5)]);
}

// ─── Words that are wider than a line ──────────────────────────────────────────

#[test]
fn a_word_that_is_wider_than_a_line_is_broken_between_its_letters() {
    assert_eq!(texts(&[of("a wonderful b")], &room(60.0, 500.0)), ["a ", "won", "der", "ful ", "b"]);
    // Next to what is left of it is room for more.
    assert_eq!(texts(&[of("wonderfully b")], &room(64.0, 500.0)), ["wond", "erfu", "lly ", "b"]);
    assert_eq!(texts(&[of("wonderfull b")], &room(64.0, 500.0)), ["wond", "erfu", "ll b"]);
    // Nothing is lost where one letter alone is too wide.
    assert_eq!(texts(&[of("abc")], &room(5.0, 500.0)), ["a", "b", "c"]);
    // A letter keeps its marks, and an emoji its parts.
    assert_eq!(texts(&[of("e\u{301}e\u{301}e\u{301}")], &room(20.0, 500.0)), ["e\u{301}"; 3]);
    let family = "👨\u{200d}👩\u{200d}👧";
    assert_eq!(texts(&[of(&family.repeat(2))], &room(20.0, 500.0)), [family; 2]);
    // A word of two runs goes on where the first ends.
    assert_eq!(texts(&[paragraph(vec![run("wond"), run("erful")])], &room(50.0, 500.0)), ["won", "der", "ful"]);
    // Text that does not wrap stays whole.
    let one = Room { wrap: WrapMode::None, ..room(60.0, 500.0) };
    assert_eq!(texts(&[of("a wonderful b")], &one), ["a wonderful b"]);
}

/// Each part is measured by itself, as it is drawn.
#[test]
fn the_parts_of_a_broken_word_stay_in_their_box() {
    let fonts = carlito();
    let all = [of(&"AVAToffice".repeat(9))];
    let laid = lay(&all, &room(150.0, 500.0), &fonts);
    let lines = &laid.paragraphs[0].lines;
    assert!(lines.len() > 5 && lines.iter().all(|line| line.ends().1 <= 150.0 + SLACK && line.ends().1 > 100.0));
    assert!(lines.windows(2).all(|two| two[0].bytes().end == two[1].bytes().start), "all letters are there");
    assert_eq!(laid.byte_at((-5.0, lines[2].top + 1.0), &fonts).1, lines[2].bytes().start);
}

// ─── Columns ───────────────────────────────────────────────────────────────────

/// Two columns of 100 px and 20 px between them, which have room for three lines each.
fn two_columns() -> Room {
    Room { flow: Flow { columns: 2, gap: 20.0, ..Flow::default() }, ..room(220.0, 3.0 * LINE + 5.0) }
}

/// The text of each line, where it begins and how far down it is, in lines.
fn places(paragraphs: &[BodyParagraph], room: &Room) -> Vec<(String, f64, f64)> {
    let tops = heights(paragraphs, room).into_iter().map(|line| px(line.0 / LINE));
    lines(paragraphs, room).into_iter().zip(tops).map(|((text, x), top)| (text, px(x), top)).collect()
}

/// §21.1.2.1.1: the lines fill the first column and go on in the next one.
#[test]
fn a_text_fills_its_columns_one_after_the_other() {
    let at = |text: &str, x, top| (text.to_string(), x, top);
    let text = [of("aaaaaa bbbbbb cccccc dddddd eeeeee")];
    let all = [at("aaaaaa ", 0.0, 0.0), at("bbbbbb ", 0.0, 1.0), at("cccccc ", 0.0, 2.0), at("dddddd ", 120.0, 0.0), at("eeeeee", 120.0, 1.0)];
    assert_eq!(places(&text, &two_columns()), all);
    // The last one takes the rest.
    let more = places(&[of(&"aaaaaa ".repeat(9))], &two_columns());
    assert_eq!((more[2].clone(), more[8].clone()), (at("aaaaaa ", 0.0, 2.0), at("aaaaaa ", 120.0, 5.0)));
    // From right to left.
    let turned = Room { flow: Flow { from_right: true, ..two_columns().flow }, ..two_columns() };
    assert_eq!(places(&text, &turned).iter().map(|line| line.1).collect::<Vec<_>>(), [120.0, 120.0, 120.0, 0.0, 0.0]);
    // Lines that do not wrap have one column.
    let one = Room { wrap: WrapMode::None, ..two_columns() };
    assert_eq!(places(&text, &one).len(), 1);
}

#[test]
fn columns_are_held_where_the_longest_of_them_is() {
    let text = [of("aaaaaa bbbbbb cccccc dddddd")];
    let tops = |anchor| heights(&text, &Room { anchor, ..two_columns() }).iter().map(|line| line.0).collect::<Vec<_>>();
    assert_eq!(tops(VAnchor::Bottom), [5.0, px(5.0 + LINE), px(5.0 + 2.0 * LINE), 5.0]);
    // What they cover is the room of both.
    let fonts = FontCache::new();
    let (x, y, w, h) = lay(&text, &two_columns(), &fonts).covered;
    assert_eq!((x, y, w, px(h)), (0.0, 0.0, 216.0, px(3.0 * LINE)));
}

/// The space before a paragraph is not at the head of a column, and its bullet goes with it.
#[test]
fn a_paragraph_goes_on_in_the_next_column() {
    let bullet = || Some(Box::new(Bullet { run: run("•"), level: 0, number: None }));
    let item = |text: &str| BodyParagraph { bullet: bullet(), indent_rest_px: 20.0, before: Height::Px(LINE), ..of(text) };
    let all = [item("aa"), item("bb"), item("cc")];
    assert_eq!(places(&all, &two_columns()).iter().map(|line| (line.1, line.2)).collect::<Vec<_>>(), [(20.0, 0.0), (20.0, 2.0), (140.0, 0.0)]);
    let fonts = FontCache::new();
    let laid = lay(&all, &two_columns(), &fonts);
    assert_eq!(drawn(&laid, &fonts).iter().map(|word| word.0).collect::<Vec<_>>(), [0.0, 20.0, 0.0, 20.0, 120.0, 140.0]);
}

/// A point is in the nearest column, also below its last line.
#[test]
fn a_point_finds_the_letter_in_its_column() {
    let (text, fonts) = ([of("aaaaaa bbbbbb cccccc dddddd")], FontCache::new());
    let laid = lay(&text, &two_columns(), &fonts);
    let at = |x, line: f64| laid.byte_at((x, (line + 0.5) * LINE), &fonts).1;
    assert_eq!([at(2.0, 1.0), at(122.0, 0.0), at(122.0, 2.0), at(107.0, 2.0), at(113.0, 0.0)], [7, 21, 21, 21, 21]);
    assert_eq!(laid.boxes(0, &(14..23), &fonts).len(), 2);
}

/// Whatever a file says of its columns, each has room and lies in the box.
#[test]
fn columns_stay_in_their_box() {
    for (columns, gap) in [(2, 1e12), (16, 1e12), (16, 0.0), (16, -5.0), (3, f64::INFINITY)] {
        let room = Room { flow: Flow { columns, gap, ..Flow::default() }, ..room(300.0, 50.0) };
        let all = [of(&"a b c ".repeat(40))];
        let laid = lay(&all, &room, &FontCache::new()).paragraphs.remove(0);
        assert!(laid.lines.iter().all(|line| line.ends().0 >= 0.0 && line.ends().0 < 300.0), "{columns} {gap}");
        assert_eq!(laid.lines.iter().map(|line| line.bytes().len()).sum::<usize>(), 240, "{columns} {gap}");
    }
}

// ─── Lines from side to side ───────────────────────────────────────────────────

/// Where the words of each line begin and what each line ends at.
fn spread(align: ParaAlign, text: &str, wide: f64) -> Vec<(Vec<f64>, f64)> {
    let all = [BodyParagraph { align, ..of(text) }];
    let laid = lay(&all, &room(wide, 500.0), &FontCache::new());
    let line = |line: &LaidLine| (line.pieces.iter().filter(|piece| piece.x1 > piece.x0).map(|piece| px(piece.x0)).collect(), px(line.ends().1));
    laid.paragraphs[0].lines.iter().map(line).collect()
}

/// §20.1.10.59: the blanks between the words take what the line has left. The last line of a
/// paragraph is not stretched, and neither is one that a break ends.
#[test]
fn a_justified_line_reaches_both_sides() {
    let (just, one) = (ParaAlign::Justify, |x: &[f64], end| (x.to_vec(), end));
    // "aa bb cc" has 128 px of 160, and two gaps.
    assert_eq!(spread(just, "aa bb cc ddddd", 160.0), [one(&[0.0, 64.0, 128.0], 160.0), one(&[0.0], 80.0)]);
    assert_eq!(spread(just, "aa bb\u{b}cc", 160.0), [one(&[0.0, 48.0], 80.0), one(&[0.0], 32.0)]);
    // Each blank is as wide as any other.
    assert_eq!(spread(just, "aa  bb cc dddddd", 192.0)[0], one(&[0.0, 96.0, 160.0], 192.0));
    // One word has no gap.
    assert_eq!(spread(just, "aaaaa bbbbbbbbb", 160.0)[0], one(&[0.0], 96.0));
    // East Asian letters are words.
    assert_eq!(spread(just, "文字文字文字", 144.0)[0], one(&[0.0, 37.333, 74.667, 112.0], 144.0));
    // Only what follows a tab is stretched.
    assert_eq!(spread(just, "a\tbb cc ddddddd", 200.0)[0], one(&[0.0, 16.0, 96.0, 168.0], 200.0));
}

#[test]
fn a_distributed_line_reaches_both_sides_at_the_end_too() {
    let one = |x: &[f64], end| (x.to_vec(), end);
    assert_eq!(spread(ParaAlign::Distribute, "aa bb cc", 160.0), [one(&[0.0, 64.0, 128.0], 160.0)]);
    // A word alone stands in the middle.
    assert_eq!(spread(ParaAlign::Distribute, "aa", 160.0), [one(&[64.0], 96.0)]);
}

/// For Thai it is the letters that are spread, and the marks stay on theirs.
#[test]
fn the_letters_of_a_line_are_spread_for_thai() {
    let fonts = FontCache::new();
    let all = [BodyParagraph { align: ParaAlign::DistributeLetters, ..of("abcd efghijkl") }];
    let laid = lay(&all, &room(160.0, 500.0), &fonts);
    let words: Vec<_> = drawn(&laid, &fonts).into_iter().map(|word| (word.0, word.3)).collect();
    assert_eq!(words, [(0.0, "a".into()), (48.0, "b".into()), (96.0, "c".into()), (144.0, "d".into()), (0.0, "efghijkl".into())]);
    assert_eq!([30.0, 60.0, 159.0].map(|x| laid.byte_at((x, 10.0), &fonts)), [(0, 1), (0, 1), (0, 5)]);
    let marks = [BodyParagraph { align: ParaAlign::DistributeLetters, ..of("ที่นี่ กกกกกกกกก") }];
    let words = drawn(&lay(&marks, &room(160.0, 500.0), &fonts), &fonts);
    assert_eq!(words.iter().take(2).map(|word| (word.0, word.3.as_str())).collect::<Vec<_>>(), [(0.0, "ที่"), (144.0, "นี่")]);
}

/// Selected words of a stretched line meet, and a point in a wide gap is at the nearer word.
#[test]
fn a_stretched_line_is_selected_as_it_stands() {
    let fonts = FontCache::new();
    let all = [BodyParagraph { align: ParaAlign::Justify, ..of("aa bb cc ddddd") }];
    let laid = lay(&all, &room(160.0, 500.0), &fonts);
    let boxes = |from: usize, to: usize| laid.boxes(0, &(from..to), &fonts).into_iter().map(|b| (px(b.0), px(b.2))).collect::<Vec<_>>();
    assert_eq!(boxes(0, 5), [(0.0, 96.0)]);
    assert_eq!(boxes(0, 3), [(0.0, 64.0)], "the blank is as wide as its gap");
    assert_eq!([40.0, 60.0].map(|x| laid.byte_at((x, 10.0), &fonts)), [(0, 2), (0, 3)]);
}

// ─── From right to left ────────────────────────────────────────────────────────

fn rtl(text: &str) -> BodyParagraph {
    BodyParagraph { is_rtl: true, align: ParaAlign::Right, ..of(text) }
}

/// The words that are drawn, without the marks for the canvas, from left to right in each line.
fn seen(paragraphs: &[BodyParagraph], room: &Room) -> Vec<(f64, String)> {
    let fonts = FontCache::new();
    let mut words = drawn(&lay(paragraphs, room, &fonts), &fonts);
    words.sort_by(|a, b| (a.1, a.0).partial_cmp(&(b.1, b.0)).unwrap());
    let plain = |text: &str| text.replace(|c| matches!(c, '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'), "");
    words.into_iter().map(|word| (word.0, plain(&word.3))).collect()
}

fn word(x: f64, text: &str) -> (f64, String) {
    (x, text.to_string())
}

/// UAX #9: a Hebrew sentence with an English word in it, and the other way round.
#[test]
fn words_stand_in_the_order_of_their_direction() {
    let room = room(400.0, 500.0);
    assert_eq!(seen(&[of("ab אב גד cd")], &room), [word(0.0, "ab"), word(48.0, "גד"), word(96.0, "אב"), word(144.0, "cd")]);
    // 352 = 400 less three words and the blanks between them.
    assert_eq!(seen(&[rtl("אב ab cd גד")], &room), [word(224.0, "גד"), word(272.0, "ab"), word(320.0, "cd"), word(368.0, "אב")]);
    // A full stop ends the sentence at its left, and a number runs from the left.
    assert_eq!(seen(&[rtl("אב 12.5.")], &room), [word(272.0, "."), word(288.0, "12.5"), word(368.0, "אב")]);
    // The blank at the end of a line hangs out of it, on the side where the line ends.
    let two = [rtl("אבגד הוזח")];
    let laid = lay(&two, &self::room(80.0, 500.0), &FontCache::new());
    assert_eq!(laid.paragraphs[0].lines.iter().map(LaidLine::ends).collect::<Vec<_>>(), [(0.0, 80.0), (16.0, 80.0)]);
}

/// The canvas is told the direction of each word, so that a parenthesis does not turn round.
#[test]
fn a_word_is_drawn_in_its_direction() {
    let fonts = FontCache::new();
    let all = [of("a (אב) b")];
    let texts: Vec<String> = drawn(&lay(&all, &room(400.0, 500.0), &fonts), &fonts).into_iter().map(|word| word.3).collect();
    assert_eq!(texts, ["\u{202d}a\u{202c}", "\u{202d}(\u{202c}", "\u{202e}אב\u{200f}\u{202c}", "\u{202d})\u{202c}", "\u{202d}b\u{202c}"]);
    // Plain text is drawn as it is.
    let plain = [of("a (b) é")];
    assert_eq!(drawn(&lay(&plain, &room(400.0, 500.0), &fonts), &fonts).into_iter().map(|word| word.3).collect::<String>(), "a (b) é");
}

/// §20.1.10.59: `l` and `r` are the margins, whichever way the text runs. §21.1.2.2.7: its
/// indents count from the right.
#[test]
fn a_paragraph_from_right_to_left_begins_at_the_right() {
    let left = |p: BodyParagraph| seen(&[p], &room(400.0, 500.0))[0].0;
    assert_eq!(left(rtl("אב")), 368.0);
    assert_eq!(left(BodyParagraph { align: ParaAlign::Left, ..rtl("אב") }), 0.0);
    assert_eq!(left(BodyParagraph { align: ParaAlign::Center, ..rtl("אב") }), 184.0);
    assert_eq!(left(BodyParagraph { align: ParaAlign::Justify, ..rtl("אב") }), 368.0);
    assert_eq!(left(BodyParagraph { indent_first_px: 40.0, ..rtl("אב") }), 328.0);
    // From side to side as any other.
    let just = [BodyParagraph { align: ParaAlign::Justify, ..rtl("אב גד הו זחטיכ") }];
    assert_eq!(seen(&just, &room(160.0, 500.0)), [word(0.0, "הו"), word(64.0, "גד"), word(128.0, "אב"), word(80.0, "זחטיכ")]);
}

#[test]
fn a_bullet_stands_at_the_right_of_text_from_right_to_left() {
    let bullet = |text: &str| Some(Box::new(Bullet { run: run(text), level: 0, number: None }));
    let p = |text: &str| BodyParagraph { bullet: bullet(text), indent_rest_px: 40.0, ..rtl("אב") };
    assert_eq!(seen(&[p("•")], &room(400.0, 500.0)), [word(328.0, "אב"), word(384.0, "•")]);
    let fonts = FontCache::new();
    let all = [p("1.")];
    let number = drawn(&lay(&all, &room(400.0, 500.0), &fonts), &fonts).remove(0);
    assert_eq!((number.0, &number.3[..]), (368.0, "\u{2067}1.\u{2069}"));
}

/// Tabs count from the right too, and one that ends its text ends it on the other side.
#[test]
fn tabs_go_the_way_of_their_paragraph() {
    let stop = |at, align| BodyParagraph { tabs: vec![TabStop { at, align }], ..rtl("אב\tגד") };
    let at = |align| seen(&[stop(100.0, align)], &room(400.0, 500.0))[0].0;
    assert_eq!([TabAlign::L, TabAlign::Ctr, TabAlign::R].map(at), [268.0, 284.0, 300.0]);
    // 12.5 with its full stop 100 px from the right.
    let number = BodyParagraph { tabs: vec![TabStop { at: 100.0, align: TabAlign::Dec }], ..rtl("אב\t12.5") };
    assert_eq!(seen(&[number], &room(400.0, 500.0))[0], word(268.0, "12.5"));
}

/// A point on a letter is that letter, whichever way it runs, and what is selected of a line is
/// where its letters are.
#[test]
fn letters_of_both_directions_are_found_where_they_stand() {
    let fonts = FontCache::new();
    let texts = ["ab אב גד cd", "אב ab cd גד 12", "(אב) \"cd\"\tגד ef."];
    for (all, wide) in texts.iter().flat_map(|text| [([of(text)], 500.0), ([rtl(text)], 500.0), ([rtl(text)], 120.0)]) {
        let laid = lay(&all, &room(wide, 500.0), &fonts);
        for (at, c) in all[0].text().char_indices().filter(|(_, c)| !c.is_whitespace()) {
            let boxes = laid.boxes(0, &(at..at + c.len_utf8()), &fonts);
            let [(x, y, w, h)] = boxes[..] else { panic!("{c:?}: {boxes:?}") };
            let near = |share: f64| laid.byte_at((x + w * share, y + h / 2.0), &fonts).1;
            let (before, after) = (near(0.2).min(near(0.8)), near(0.2).max(near(0.8)));
            assert_eq!((before, after), (at, at + c.len_utf8()), "{c:?} in {:?}", all[0].text());
        }
    }
    // From the English word into the Hebrew one: two parts of the line.
    let all = [of("ab אב cd")];
    let laid = lay(&all, &room(400.0, 500.0), &fonts);
    assert_eq!(laid.boxes(0, &(1..5), &fonts).iter().map(|b| (b.0, b.2)).collect::<Vec<_>>(), [(16.0, 32.0), (64.0, 16.0)]);
    assert_eq!(laid.boxes(0, &(0..10), &fonts).len(), 1);
    // The ends of a line are where it is read from and to.
    let all = [rtl("אב גד")];
    let laid = lay(&all, &room(400.0, 500.0), &fonts);
    assert_eq!([999.0, -9.0].map(|x| laid.byte_at((x, 5.0), &fonts)), [(0, 0), (0, 9)]);
}

#[test]
fn a_line_under_text_of_both_directions_has_no_gap() {
    let under = BodyRun { lines_under: 1, ..run("ab אב גד cd") };
    let (p, fonts) = ([paragraph(vec![under])], FontCache::new());
    let laid = lay(&p, &room(400.0, 500.0), &fonts);
    assert_eq!(Letters::of(&laid, &fonts).lines.iter().map(|line| (line.x, line.w)).collect::<Vec<_>>(), [(0.0, 176.0)]);
}

// ─── Upright letters in lines that go down ─────────────────────────────────────

/// The letters that stand upright in a text that goes down: the middle of each, how far along
/// its line and how far down from the first line. And the words that turn with the line.
fn upright(text: &str, room: &Room) -> (Vec<(String, f64, f64)>, Vec<String>) {
    let (all, fonts) = ([of(text)], FontCache::new());
    let letters = Letters::of(&lay(&all, room, &fonts), &fonts);
    // Without a font a baseline is 0.2 of the size below the middle of the letters.
    let half = |c: &str| if c.is_ascii() { EM / 4.0 } else { EM / 2.0 };
    let stands = letters.upright.iter().map(|word| (word.text.clone(), px(word.baseline - 0.2 * EM), px(-word.x - half(&word.text))));
    (stands.collect(), letters.words.iter().map(|word| word.text.clone()).collect())
}

fn down(upright: Upright, is_upwards: bool) -> Room {
    Room { flow: Flow { upright, is_upwards, ..Flow::default() }, ..room(80.0, 200.0) }
}

/// §20.1.10.83, `eaVert`: East Asian letters stand upright, and other ones turn. UAX #50: so do
/// brackets.
#[test]
fn east_asian_letters_stand_upright() {
    let (stands, turns) = upright("文字ab", &down(Upright::EastAsian, false));
    assert_eq!(stands, [("文".into(), 16.0, LINE / 2.0), ("字".into(), 48.0, LINE / 2.0)]);
    assert_eq!(turns, ["ab"]);
    let (stands, turns) = upright("「文」ー", &down(Upright::EastAsian, false));
    assert_eq!((stands.len(), turns.concat()), (1, "「」ー".to_string()));
    // A full stop goes to the top right of its square.
    let (stop, _) = upright("。", &down(Upright::EastAsian, false));
    assert_eq!((stop[0].1, stop[0].2), (px(16.0 - 0.6 * EM), px(LINE / 2.0 - 0.6 * EM)));
    // Across its box nothing turns.
    assert!(upright("文字ab", &down(Upright::None, false)).0.is_empty());
}

/// `wordArtVert`: "one letter on top of another", in lines that go from left to right.
#[test]
fn stacked_letters_stand_below_each_other() {
    let step = LINE;
    // Two letters have room in a line. The first line is at the foot of the box on its end.
    let (stands, turns) = upright("abc", &down(Upright::All, true));
    assert_eq!(stands, [("a".into(), px(step / 2.0), px(200.0 - LINE / 2.0)), ("b".into(), px(step * 1.5), px(200.0 - LINE / 2.0)), ("c".into(), px(step / 2.0), px(200.0 - 1.5 * LINE))]);
    assert!(turns.is_empty());
    let (stands, _) = upright("abc", &down(Upright::All, false));
    assert_eq!((stands[0].2, stands[2].2), (px(LINE / 2.0), px(1.5 * LINE)));
    // A letter and its marks are one, and a click finds them.
    let (all, fonts) = ([of("ae\u{301}")], FontCache::new());
    let laid = lay(&all, &down(Upright::All, true), &fonts);
    assert_eq!(laid.boxes(0, &(1..4), &fonts), [(LINE, 200.0 - LINE, LINE, LINE)]);
    assert_eq!([(5.0, 190.0), (LINE + 5.0, 190.0), (76.0, 190.0)].map(|at| laid.byte_at(at, &fonts).1), [0, 1, 4]);
    assert_eq!(laid.covered, (0.0, 200.0 - LINE, 2.0 * LINE, LINE));
}

/// They are painted turned back, and what is painted after them is not.
#[test]
fn upright_letters_are_turned_back() {
    let (all, fonts, p) = ([of("文a")], FontCache::new(), RecordingPainter::new());
    let laid = lay(&all, &down(Upright::EastAsian, false), &fonts);
    Letters::of(&laid, &fonts).paint(&p, (100.0, 10.0)).unwrap();
    let cmds = p.take();
    let turned = cmds.iter().position(|cmd| matches!(cmd, DrawCmd::Rotate { .. })).expect("a turn");
    assert!(matches!(cmds[turned - 1], DrawCmd::Save) && matches!(cmds.last(), Some(DrawCmd::Restore)));
    let Some(DrawCmd::FillText { x, y, .. }) = cmds[turned..].iter().find(|cmd| matches!(cmd, DrawCmd::FillText { .. })) else { panic!("a letter") };
    // Its middle is 16 px along the line and half a line down, from (100, 10).
    assert_eq!((px(*y - 0.2 * EM), px(-*x - EM / 2.0)), (116.0, px(10.0 + LINE / 2.0)));
}

// ─── Letters ───────────────────────────────────────────────────────────────────

/// §20.1.10.66: smaller letters stand on the line of the larger ones, or at the top, the middle
/// or the foot of them.
#[test]
fn letters_of_several_sizes_are_aligned() {
    let fonts = FontCache::new();
    let small = |font_align| {
        let runs = vec![BodyRun { font_pt: 12.0, line_pt: 12.0, ..run("s") }, run("L")];
        let words = drawn(&lay(&[BodyParagraph { font_align, ..paragraph(runs) }], &room(500.0, 500.0), &fonts), &fonts);
        assert_eq!(words[1].1, px(LINE * 0.8 / 1.2), "the large ones stay");
        words[0].1
    };
    // Without a font the baseline is 0.8 of the size down, in a line of 1.2.
    assert_eq!([FontAlign::Auto, FontAlign::Base].map(small), [px(0.8 * EM); 2]);
    assert_eq!([FontAlign::T, FontAlign::Ctr, FontAlign::B].map(small), [px(0.4 * EM), px(0.7 * EM), px(EM)]);
}

/// §21.1.2.3.4: the colour is behind the letters, without a seam between the words.
#[test]
fn marked_letters_have_a_colour_behind_them() {
    let marked = BodyRun { mark: Some("#ffff00".into()), ..run("two words ") };
    let (all, fonts, p) = ([paragraph(vec![run("one "), marked, run("four")])], FontCache::new(), RecordingPainter::new());
    Letters::of(&lay(&all, &room(230.0, 500.0), &fonts), &fonts).paint(&p, (0.0, 0.0)).unwrap();
    let cmds = p.take();
    let DrawCmd::SetFillStyle(color) = &cmds[0] else { panic!("a colour first: {:?}", cmds[0]) };
    let DrawCmd::FillRect { x, y, w, h } = cmds[1] else { panic!("then its box: {:?}", cmds[1]) };
    // The blank at the end of the line has none.
    assert_eq!((&color[..], x, y, w, h), ("#ffff00", 64.0, 0.0, 144.0, LINE));
    assert_eq!(cmds.iter().filter(|cmd| matches!(cmd, DrawCmd::FillRect { .. })).count(), 1);
}

#[test]
fn letters_stand_apart_as_their_run_says() {
    let fonts = FontCache::new();
    let p = [paragraph(vec![BodyRun { spacing: 4.0, ..run("abc") }, run("d")])];
    let laid = lay(&p, &room(500.0, 500.0), &fonts);
    let words: Vec<_> = drawn(&laid, &fonts).into_iter().map(|word| (word.0, word.3)).collect();
    assert_eq!(words, [(0.0, "a".into()), (20.0, "b".into()), (40.0, "c".into()), (60.0, "d".into())]);
    // Letters never go back.
    let tight = [paragraph(vec![BodyRun { spacing: -50.0, ..run("abc") }])];
    assert_eq!(lay(&tight, &room(500.0, 500.0), &fonts).covered.2, 0.0);
    // Those that join each other stay together.
    let joined = [paragraph(vec![BodyRun { spacing: 4.0, ..run("سلام") }])];
    let laid = lay(&joined, &room(500.0, 500.0), &fonts);
    assert_eq!(drawn(&laid, &fonts).len(), 1);
}

/// `rPr@cap` (§21.1.2.3.9): what is drawn is not what was typed.
#[test]
fn capitals_are_drawn_and_not_typed() {
    let fonts = FontCache::new();
    let shown = |capitals, text: &str| {
        let p = [paragraph(vec![BodyRun { capitals, ..run(text) }])];
        let laid = lay(&p, &room(500.0, 500.0), &fonts);
        assert_eq!(p[0].text(), text);
        drawn(&laid, &fonts).into_iter().map(|word| (word.0, word.3)).collect::<Vec<_>>()
    };
    assert_eq!(shown(Capitals::All, "aß1"), [(0.0, "ASS1".into())]);
    // Small ones are smaller: 24 points make 16 px a letter, and those 12.8.
    assert_eq!(shown(Capitals::Small, "Aa a"), [(0.0, "A".into()), (16.0, "A".into()), (44.8, "A".into())]);
}

#[test]
fn raised_letters_stand_above_the_line() {
    let fonts = FontCache::new();
    let p = [paragraph(vec![run("x"), BodyRun { font_pt: 16.0, rise: 9.6, lines_through: 1, lines_under: 1, ..run("2") }])];
    let laid = lay(&p, &room(500.0, 500.0), &fonts);
    let words = drawn(&laid, &fonts);
    assert_eq!(px(words[0].1 - words[1].1), 9.6);
    assert!(words[1].2.contains(" 16pt "), "{}", words[1].2);
}

/// The line under a text goes through the blanks between its words, and not under the one at
/// the end of a line.
#[test]
fn lines_under_letters_have_no_gap() {
    let fonts = FontCache::new();
    let p = [paragraph(vec![BodyRun { lines_under: 1, ..run("one two three") }])];
    let laid = lay(&p, &room(130.0, 500.0), &fonts);
    let painter = RecordingPainter::new();
    Letters::of(&laid, &fonts).paint(&painter, (0.0, 0.0)).unwrap();
    let under: Vec<_> = painter.take().into_iter().filter_map(|cmd| if let DrawCmd::FillRect { x, w, .. } = cmd { Some((px(x), px(w))) } else { None }).collect();
    assert_eq!(under, [(0.0, 112.0), (0.0, 80.0)]);
}

// ─── What a point and a part cover ─────────────────────────────────────────────

/// All that can stand in a text: blanks, breaks, tabs, capitals, letters that stand apart, a
/// ligature, and letters with marks.
fn mixed() -> [BodyParagraph; 3] {
    let p = paragraph(vec![
        run("first office  "),
        BodyRun { capitals: Capitals::Small, ..run("Straße") },
        run("\t"),
        BodyRun { spacing: 3.0, ..run("wide e\u{301}") },
        run("\u{b}"),
        run("文字 end "),
    ]);
    [p, paragraph(vec![run("")]), of("last")]
}

fn carlito() -> FontCache {
    let mut fonts = FontCache::new();
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/Carlito-Regular.ttf")).expect("a font");
    fonts.insert(DEFAULT_FONT_FAMILY, bytes, 400, false).expect("a font");
    fonts
}

/// A point at the left of a letter is the letter, wherever the lines end and whatever is drawn
/// for it.
#[test]
fn a_point_on_a_letter_is_that_letter() {
    let all = mixed();
    for (fonts, wide) in [(FontCache::new(), 170.0), (carlito(), 170.0), (carlito(), 2000.0)] {
        let laid = lay(&all, &room(wide, 500.0), &fonts);
        let mut seen = 0;
        for (n, p) in laid.paragraphs.iter().enumerate() {
            for (at, c) in p.of.text().char_indices() {
                let boxes = laid.boxes(n, &(at..at + c.len_utf8()), &fonts);
                let Some(&(x, y, w, h)) = boxes.first() else {
                    assert!(matches!(c, BREAK | '\u{301}' | ' '), "{c:?} has no box");
                    continue;
                };
                assert_eq!(laid.byte_at((x + w * 0.2, y + h / 2.0), &fonts), (n, at), "{c:?}");
                seen += 1;
            }
        }
        assert!(seen >= 35, "{seen}");
    }
}

/// The boxes of the parts of a line are that of the whole line, without a gap.
#[test]
fn parts_of_a_line_meet() {
    let (all, fonts) = (mixed(), carlito());
    let laid = lay(&all, &room(2000.0, 500.0), &fonts);
    let whole = laid.boxes(0, &(0..all[0].text().len()), &fonts);
    assert_eq!(whole.len(), 2);
    let mut x = whole[0].0;
    let first = laid.paragraphs[0].lines[0].bytes();
    for (at, c) in all[0].text()[first].char_indices().filter(|(_, c)| *c != BREAK) {
        for (left, _, w, _) in laid.boxes(0, &(at..at + c.len_utf8()), &fonts) {
            assert_eq!(px(left), px(x), "{c:?}");
            x = left + w;
        }
    }
    assert_eq!(px(x), px(whole[0].0 + whole[0].2));
}

#[test]
fn a_point_beside_the_text_is_the_nearest_letter() {
    let fonts = FontCache::new();
    let all = [of("one two"), paragraph(vec![run("")]), paragraph(vec![run("a"), run("\u{b}"), run("b")])];
    let laid = lay(&all, &room(60.0, 500.0), &fonts);
    let at = |line: f64, x: f64| laid.byte_at((x, (line + 0.5) * LINE), &fonts);
    assert_eq!([at(-3.0, 0.0), at(0.0, -9.0), at(0.0, 999.0), at(1.0, 999.0)], [(0, 0), (0, 0), (0, 4), (0, 7)]);
    assert_eq!([at(2.0, 30.0), at(3.0, 999.0), at(4.0, 0.0), at(9.0, 999.0)], [(1, 0), (2, 1), (2, 2), (2, 3)]);
}

/// The letters of a ligature share it.
#[test]
fn a_part_of_a_ligature_has_a_part_of_it() {
    let fonts = carlito();
    let all = [of("fi")];
    let laid = lay(&all, &room(500.0, 500.0), &fonts);
    let [f, both] = [0..1, 0..2].map(|bytes| laid.boxes(0, &bytes, &fonts)[0]);
    assert!(f.2 > 0.2 * both.2 && f.2 < 0.8 * both.2, "{} of {}", f.2, both.2);
}

/// What is found is in the text as it was typed: over the end of a line, in capitals, and not
/// in the number before it.
#[test]
fn a_search_finds_what_was_typed() {
    let fonts = FontCache::new();
    let bullet = Bullet { run: run("1."), level: 0, number: Some((1, "decimal")) };
    let p = [BodyParagraph { bullet: Some(Box::new(bullet)), ..paragraph(vec![BodyRun { capitals: Capitals::All, ..run("one two 1") }]) }];
    let laid = lay(&p, &room(100.0, 500.0), &fonts);
    let find = |needle: &str| laid.paragraphs[0].find(needle, crate::SearchOpts::default(), &fonts);
    assert_eq!(find("one two").iter().map(Vec::len).collect::<Vec<_>>(), [2]);
    assert_eq!(find("1").len(), 1);
    let search = BodyHighlight { needle: "o", opts: Default::default(), fill: "#ffff00", alpha: 0.4, active: None };
    assert_eq!(count_places(&p, Some(&search)), 2);
    assert_eq!(paint_text(&RecordingPainter::new(), &laid, &fonts, Some(&search), 0).unwrap(), 2);
}

#[test]
fn a_link_is_where_its_letters_are() {
    let fonts = FontCache::new();
    let p = [paragraph(vec![run("go "), BodyRun { link: Some("there".into()), ..run("here or") }, run(" x")])];
    let links = lay(&p, &room(120.0, 500.0), &fonts).links();
    let places: Vec<_> = links.iter().map(|((x, y, _, _), link)| (px(*x), px(*y), &**link)).collect();
    assert_eq!(places, [(48.0, 0.0, "there"), (0.0, px(LINE), "there")]);
}
