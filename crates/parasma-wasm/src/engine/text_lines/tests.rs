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
        tabs: Vec::new(),
        tab_every: 96.0,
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
    // A word that is too wide has a line for itself.
    assert_eq!(texts(&[of("a wonderful b")], &room(60.0, 500.0)), ["a ", "wonderful ", "b"]);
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
    assert_eq!(stops(BodyParagraph { tabs: vec![200.0, 50.0], ..of("a\tb\tc") }), [0.0, 50.0, 200.0]);
    assert_eq!(stops(BodyParagraph { indent_rest_px: 30.0, ..of("a\tb\tc") }), [0.0, 30.0, 96.0]);
    assert_eq!(stops(BodyParagraph { tab_every: 40.0, ..of("abc\tb") }), [0.0, 80.0]);
    // Past the end of the line it goes to the next one, unless nothing follows it.
    let fonts = FontCache::new();
    let far = [of("a\t\t\t\tb"), of("a\t\t\t\t")];
    let laid = lay(&far, &room(300.0, 500.0), &fonts);
    assert_eq!(laid.paragraphs.iter().map(|p| p.lines.len()).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(drawn(&laid, &fonts)[1].0, 96.0);
}

// ─── Letters ───────────────────────────────────────────────────────────────────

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
