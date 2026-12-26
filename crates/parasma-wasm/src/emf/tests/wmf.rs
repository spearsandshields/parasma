//! Pictures in the older format, which are made here record by record.

use super::*;
use crate::emf::MAX_BYTES;
use crate::test_clock::processor_seconds;

/// The bytes of a record of `function`: its size in words, then its parameters.
fn record(function: u16, parameters: &[u8]) -> Vec<u8> {
    let words = 3 + parameters.len().div_ceil(2) as u32;
    let mut bytes = [&words.to_le_bytes()[..], &function.to_le_bytes(), parameters].concat();
    bytes.resize(2 * words as usize, 0);
    bytes
}

fn words(words: &[i16]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// A record all of whose parameters are words.
fn short(function: u16, parameters: &[i16]) -> Vec<u8> {
    record(function, &words(parameters))
}

/// The header with the box of the picture: left, top, right and bottom.
fn placeable([left, top, right, bottom]: [i16; 4]) -> Vec<u8> {
    [&[0xD7, 0xCD, 0xC6, 0x9A][..], &words(&[0, left, top, right, bottom, 96, 0, 0, 0])].concat()
}

/// A file with `records`, after `first` if it has a header with a box.
fn file(first: Vec<u8>, records: &[Vec<u8>]) -> Vec<u8> {
    [first, words(&[1, 9, 0x300, 0, 0, 16, 0, 0, 0]), records.concat(), short(0, &[])].concat()
}

/// A picture with `records`, 100 by 50 units large, on 200 by 100 pixels.
fn ops(records: &[Vec<u8>]) -> Vec<Op> {
    ops_of(&file(placeable([0, 0, 100, 50]), records))
}

fn ops_of(bytes: &[u8]) -> Vec<Op> {
    let rec = RecordingPainter::default();
    render::paint(&parse(bytes).expect("a picture"), &rec, &FontCache::new(), 0.0, 0.0, 200.0, 100.0).unwrap();
    rec.ops()
}

/// From (0, 0) to `x` and `y`.
fn line_to(x: i16, y: i16) -> Vec<u8> {
    [short(0x0214, &[0, 0]), short(0x0213, &[y, x])].concat()
}

fn lines(ops: &[Op]) -> Vec<((f64, f64), (f64, f64))> {
    ops.windows(2).filter_map(|pair| if let [Op::MoveTo(x, y), Op::LineTo(x1, y1)] = pair { Some(((*x, *y), (*x1, *y1))) } else { None }).collect()
}

#[test]
fn a_window_fills_the_place_of_the_picture() {
    let end = |first: Vec<u8>, records: &[Vec<u8>]| lines(&ops_of(&file(first, records)))[0].1;
    let window = |org: [i16; 2], ext: [i16; 2]| [short(0x020B, &org), short(0x020C, &ext)].concat();
    let boxed = placeable([0, 0, 100, 50]);
    assert_eq!(end(boxed.clone(), &[line_to(50, 25)]), (100.0, 50.0));
    // Another window than the box, and one that goes up.
    assert_eq!(end(boxed.clone(), &[window([10, 20], [40, 80]), line_to(60, 30)]), (100.0, 50.0));
    assert_eq!(end(boxed.clone(), &[window([50, 0], [-50, 100]), line_to(50, 40)]), (100.0, 20.0));
    // The map mode and the viewport of the program that made it say nothing here.
    let others = [short(0x0103, &[1]), short(0x020D, &[7, 7]), short(0x020E, &[7, 7])].concat();
    assert_eq!(end(boxed.clone(), &[others, line_to(50, 25)]), (100.0, 50.0));
    // Moved, and scaled as a cropped picture is: y before x, and under before over the line.
    assert_eq!(end(boxed.clone(), &[short(0x020F, &[5, 10]), line_to(60, 30)]), (100.0, 50.0));
    assert_eq!(end(boxed.clone(), &[short(0x0412, &[1, 3, 1, 2]), line_to(25, 5)]), (100.0, 30.0));
    assert_eq!(end(boxed, &[short(0x0410, &[1, 5, 1, 2]), line_to(50, 25)]), (50.0, 10.0));
    // Without a box the first window is the size of the picture.
    assert_eq!(end(Vec::new(), &[window([0, 0], [50, 100]), window([0, 0], [100, 200]), line_to(100, 50)]), (100.0, 50.0));
    assert_eq!(end(placeable([0; 4]), &[window([0, 0], [50, 100]), line_to(50, 25)]), (100.0, 50.0));
}

/// Of the rectangles the last side comes first, of a pen its style, and points are x before y.
#[test]
fn shapes_have_their_sides_and_colours() {
    let green_pen = record(0x02FA, &words(&[0, 3, 0, 0x7F00, 0]));
    let red_brush = record(0x02FC, &words(&[0, 0x00FF, 0, 0]));
    let select = |n: i16| short(0x012D, &[n]);
    let shape = |record: Vec<u8>| ops(&[green_pen.clone(), red_brush.clone(), select(0), select(1), record]);
    let of = |ops: &[Op]| ops.iter().filter(|op| !matches!(op, Op::BeginPath | Op::ClearLineDash)).cloned().collect::<Vec<_>>();
    let drawn = [Op::ClosePath, Op::FillStyle("#ff0000".into()), Op::FillAlternate, Op::StrokeStyle("#007f00".into()), Op::LineWidth(6.0), Op::Stroke];
    let corners = [Op::MoveTo(20.0, 40.0), Op::LineTo(60.0, 40.0), Op::LineTo(60.0, 80.0), Op::LineTo(20.0, 80.0)];
    assert_eq!(of(&shape(short(0x041B, &[40, 30, 20, 10]))), [&corners[..], &drawn].concat());
    assert_eq!(of(&shape(short(0x0324, &[4, 10, 20, 30, 20, 30, 40, 10, 40]))), [&corners[..], &drawn].concat());
    assert_eq!(of(&shape(short(0x0325, &[4, 10, 20, 30, 20, 30, 40, 10, 40]))), [&corners[..], &drawn[3..]].concat());
    let two = short(0x0538, &[2, 2, 2, 1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(lines(&shape(two)), [((2.0, 4.0), (6.0, 8.0)), ((10.0, 12.0), (14.0, 16.0))]);
    assert!(shape(short(0x0418, &[40, 30, 20, 10])).contains(&Op::Ellipse(40.0, 60.0, 20.0, 20.0)));
    // The end of an arc comes first: from the top to the left.
    for function in [0x0817, 0x081A, 0x0830] {
        let ops = shape(short(function, &[30, 0, 0, 20, 40, 30, 20, 10]));
        let arc = ops.iter().find_map(|op| if let Op::Arc(of, from, to) = op { Some((*of, from.to_degrees(), to.to_degrees())) } else { None });
        assert_eq!(arc, Some(([40.0, 60.0, 20.0, 20.0], -90.0, 180.0)));
    }
    assert!(shape(short(0x061C, &[8, 4, 40, 30, 20, 10])).contains(&Op::Ellipse(24.0, 48.0, 4.0, 8.0)));
    assert!(ops(&[record(0x041F, &words(&[0, 0x00FF, 6, 5]))]).contains(&Op::FillRect(10.0, 12.0, 2.0, 2.0)));
    // The brush alone, over a rectangle that has a height and a width.
    let flood = record(0x061D, &words(&[0x0021, 0x00F0, 10, 20, 6, 5]));
    assert!(shape(flood).contains(&Op::FillRect(10.0, 12.0, 40.0, 20.0)));
}

/// A new object has the lowest number that is free, and those that are not drawn have one too.
#[test]
fn objects_are_numbered_from_the_lowest_that_is_free() {
    let pen = |red: i16| record(0x02FA, &words(&[0, 1, 0, red, 0]));
    let [drop, select] = [0x01F0, 0x012D].map(|function| move |n: i16| short(function, &[n]));
    let color = |records: &[Vec<u8>]| {
        let ops = ops(&[records.concat(), line_to(9, 9)]);
        ops.into_iter().find_map(|op| if let Op::StrokeStyle(color) = op { Some(color) } else { None }).expect("a colour")
    };
    assert_eq!(color(&[pen(1), pen(2), pen(3), drop(1), drop(0), drop(0), pen(4), pen(5), pen(6), select(0)]), "#040000");
    assert_eq!(color(&[pen(1), pen(2), pen(3), drop(1), drop(0), drop(0), pen(4), pen(5), pen(6), select(1)]), "#050000");
    assert_eq!(color(&[pen(1), pen(2), pen(3), drop(1), drop(0), drop(0), pen(4), pen(5), pen(6), select(3)]), "#060000");
    let [palette, region, pattern] = [0x00F7, 0x06FF, 0x0142].map(|function| short(function, &[0; 8]));
    assert_eq!(color(&[palette, region, pattern, pen(7), select(3)]), "#070000");
}

/// A font of 10 units for the characters of `charset`.
fn font(face: &[u8], charset: u8, escapement: i16) -> Vec<u8> {
    let mut parameters = words(&[-10, 0, escapement, escapement, 700]);
    parameters.extend([1, 0, 0, charset, 0, 0, 0, 0]);
    parameters.extend(face);
    parameters.push(0);
    [record(0x02FB, &parameters), short(0x012D, &[0])].concat()
}

/// A text at (5, 6), its rectangle if `options` say that it has one, and its steps.
fn text(bytes: &[u8], options: i16, steps: &[i16]) -> Vec<u8> {
    let mut parameters = words(&[6, 5, bytes.len() as i16, options]);
    if options & 6 != 0 {
        parameters.extend(words(&[1, 2, 31, 22]));
    }
    parameters.extend(bytes);
    parameters.resize(parameters.len().next_multiple_of(2), 0);
    parameters.extend(words(steps));
    record(0x0A32, &parameters)
}

#[test]
fn a_text_is_bytes_in_the_code_page_of_its_font() {
    let baseline = short(0x012E, &[24]);
    let set = |face: &[u8], charset: u8, text: Vec<u8>| {
        let ops = ops(&[baseline.clone(), font(face, charset, 0), text]);
        let font = ops.iter().find_map(|op| if let Op::Font(font) = op { Some(font.clone()) } else { None });
        (texts(&ops).into_iter().map(|(text, x, y)| (text.to_owned(), x, y)).collect::<Vec<_>>(), font.unwrap_or_default())
    };
    let at = |text: &str, x: f64| (text.to_owned(), x, 12.0);
    let (drawn, css) = set(b"Arial", 0, text(b"a\x85\x80", 0, &[]));
    assert_eq!(drawn, [at("a…€", 10.0)]);
    assert!(css.starts_with("italic bold 20px \"Arial\""), "{css}");
    // An odd text has a byte more, and then the steps.
    assert_eq!(set(b"Arial", 0, text(b"abc", 0, &[7, 8, 9])).0, [at("a", 10.0), at("b", 24.0), at("c", 40.0)]);
    assert_eq!(set(b"Arial", 0, text(b"abc", 4, &[7, 8, 9])).0, [at("a", 10.0), at("b", 24.0), at("c", 40.0)]);
    assert_eq!(set(b"Arial", 0, text(b"ab", 0x2000, &[7, 1, 8, 1])).0, [at("a", 10.0), at("b", 24.0)]);
    // Fewer steps than characters are none.
    assert_eq!(set(b"Arial", 0, text(b"abc", 0, &[7])).0, [at("abc", 10.0)]);
    assert_eq!(set(b"Symbol", 2, text(b"a\xb9", 0, &[])).0.iter().map(|(text, ..)| text.as_str()).collect::<String>(), "α≠");
    // The one that has its place after it.
    let mut other = words(&[3]);
    other.extend(b"abc\0");
    other.extend(words(&[6, 5]));
    assert_eq!(set(b"Arial", 0, record(0x0521, &other)).0, [at("abc", 10.0)]);
}

/// Those of the equation editor are narrower than ours, but its integral sign goes beyond its step.
#[test]
fn a_bracket_of_an_equation_ends_where_its_step_does() {
    let ops = ops(&[short(0x012E, &[24]), font(b"Fences", 0, 0), text(b"azf", 0, &[4, 4, 20])]);
    let drawn: Vec<&Op> = ops.iter().filter(|op| matches!(op, Op::Transform(..) | Op::FillText(..))).collect();
    let sign = |sign: &str, x: f64, y: f64| Op::FillText(sign.into(), x, y);
    // A character is 10 pixels wide in these tests.
    let bracket = [Op::Transform([10.0, 12.0], [1.0; 2], 0.0), Op::Transform([0.0; 2], [0.8, 1.0], 0.0), sign("(", 0.0, 0.0)];
    assert_eq!(drawn, bracket.iter().chain(&[sign("∫", 18.0, 12.0), sign(")", 26.0, 12.0)]).collect::<Vec<_>>());
}

/// The Latin letters of a code page are those of ASCII, and a browser has the others.
#[test]
fn a_character_set_is_named_as_a_browser_names_it() {
    use crate::emf::wmf::{code_page, is_lead_byte};
    assert_eq!([0, 1, 2, 255].map(code_page), [None; 4]);
    assert_eq!([204, 238, 128, 134].map(code_page), [Some("windows-1251"), Some("windows-1250"), Some("shift_jis"), Some("gbk")]);
    // In Japanese 0xB1 is a character alone, in Chinese the first half of one.
    assert_eq!([(0xB1, 128), (0x83, 128), (0xB1, 134), (0x41, 134), (0xB1, 204)].map(|(c, set)| is_lead_byte(c, set)), [false, true, true, false, false]);
}

#[test]
fn a_rectangle_is_the_ground_of_a_text_or_its_limit() {
    let grey = record(0x0201, &[7, 7, 7, 0]);
    let ground = ops(&[grey.clone(), text(b"", 2, &[])]);
    assert_eq!(ground, [Op::FillStyle("#070707".into()), Op::FillRect(2.0, 4.0, 60.0, 40.0)]);
    let limit = ops(&[grey, text(b"a", 4, &[])]);
    assert!(limit.contains(&Op::Rect(2.0, 4.0, 60.0, 40.0)) && limit.contains(&Op::Clip));
    assert!(!limit.iter().any(|op| matches!(op, Op::FillRect(..))));
}

#[test]
fn a_clip_ends_with_its_state_or_where_it_is_taken_back() {
    let clip = short(0x0416, &[20, 30, 10, 5]);
    let dot = record(0x041F, &words(&[0, 0, 6, 5]));
    let ops = ops(&[short(0x001E, &[]), clip.clone(), dot.clone(), short(0x0127, &[-1]), dot.clone(), clip, short(0x012C, &[0]), dot]);
    let kinds: Vec<&Op> = ops.iter().filter(|op| matches!(op, Op::Rect(..) | Op::Restore | Op::FillRect(..))).collect();
    let dot = Op::FillRect(10.0, 12.0, 2.0, 2.0);
    assert_eq!(kinds, [&Op::Rect(10.0, 20.0, 50.0, 20.0), &dot, &Op::Restore, &dot, &dot]);
}

/// Two by two pixels, the upper row 1 2 and the lower 3 4, of 24 bits or of 8 with a palette.
fn bitmap(bits: i16) -> Vec<u8> {
    let head = [&words(&[40, 0, 2, 0, 2, 0, 1, bits])[..], &[0; 24]].concat();
    if bits == 8 {
        let colors: Vec<u8> = (0..=255).flat_map(|n: u8| [n, n, n, 0]).collect();
        return [head, colors, vec![3, 4, 0, 0, 1, 2, 0, 0]].concat();
    }
    [head, vec![3, 3, 3, 4, 4, 4, 0, 0, 1, 1, 1, 2, 2, 2, 0, 0]].concat()
}

/// The place of each bitmap and its pixels, by their red.
fn bitmaps(records: &[Vec<u8>]) -> Vec<([f64; 4], Vec<u8>)> {
    let bytes = file(placeable([0, 0, 100, 50]), records);
    let pic = parse(&bytes).expect("a picture");
    let place = |op: &Op| if let Op::DrawImage(_, x, y, w, h) = op { Some([*x, *y, *w, *h]) } else { None };
    ops_of(&bytes).iter().filter_map(place).zip(pic.blits.iter().map(|blit| blit.rgba.chunks_exact(4).map(|pixel| pixel[0]).collect())).collect()
}

#[test]
fn a_bitmap_follows_the_parameters_of_its_record() {
    let copy = [0x0020, 0x00CC];
    let with = |function: u16, parameters: &[i16], bits: i16| [vec![record(function, &[words(&copy), words(parameters), bitmap(bits)].concat())]].concat();
    let place = [10.0, 12.0, 40.0, 20.0];
    for bits in [8, 24] {
        // The heights before the widths, and the place last. The rows of the first two count from
        // the top, those of the third from the foot.
        assert_eq!(bitmaps(&with(0x0940, &[0, 0, 10, 20, 6, 5], bits))[0].1, [1, 2, 3, 4]);
        assert_eq!(bitmaps(&with(0x0B41, &[1, 2, 0, 0, 10, 20, 6, 5], bits)), [(place, vec![1, 2])]);
        assert_eq!(bitmaps(&with(0x0F43, &[0, 1, 2, 0, 0, 10, 20, 6, 5], bits)), [(place, vec![3, 4])]);
        assert_eq!(bitmaps(&with(0x0B41, &[1, 1, 1, 1, 10, 20, 6, 5], bits)), [(place, vec![4])]);
    }
    // Colours that are numbers of a palette.
    assert_eq!(bitmaps(&with(0x0F43, &[1, 1, 2, 0, 0, 10, 20, 6, 5], 8)), []);
}

/// Without a bitmap there is one word more, and the brush or a colour is drawn.
#[test]
fn a_record_for_a_bitmap_can_have_none() {
    let black = [0x0042, 0x0000];
    let filled = |function: u16, parameters: &[i16]| ops(&[record(function, &words(&[&black[..], parameters].concat()))]);
    let expected = [Op::FillStyle("#000000".into()), Op::FillRect(10.0, 12.0, 40.0, 20.0)];
    for function in [0x0922, 0x0940] {
        assert_eq!(filled(function, &[0, 0, 0, 10, 20, 6, 5]), expected);
    }
    for function in [0x0B23, 0x0B41] {
        assert_eq!(filled(function, &[1, 1, 0, 0, 0, 10, 20, 6, 5]), expected);
    }
}

/// The records that carry `emf` in parts of up to `most` bytes.
fn comments(emf: &[u8], most: usize) -> Vec<Vec<u8>> {
    let mut after = emf.len();
    let part = |part: &[u8]| {
        after -= part.len();
        let sizes = [1, emf.len().div_ceil(most), 0, part.len(), after, emf.len()].map(|n| n as u32);
        // The mark, the kind, a version, a checksum, no flags, the count, and the sizes.
        let mut parameters = [&words(&[15, 34 + part.len() as i16])[..], b"WMFC", &sizes[0].to_le_bytes(), &[0, 0, 1, 0], &[0, 0], &[0; 4], &sizes[1].to_le_bytes()].concat();
        parameters.extend(sizes[3..].iter().flat_map(|n| n.to_le_bytes()));
        parameters.extend(part);
        record(0x0626, &parameters)
    };
    emf.chunks(most).map(part).collect()
}

#[test]
fn the_newer_picture_inside_is_drawn_if_it_is_whole() {
    let emf = synth_emf();
    let mut records = comments(&emf, 60);
    assert!(records.len() > 2);
    records.push(line_to(50, 25));
    assert_eq!(ops(&records), ops_of(&emf));
    let own = [((0.0, 0.0), (100.0, 50.0))];
    // A part is missing, or what they give is not a picture.
    let lost = [&records[..1], &records[2..]].concat();
    assert_eq!(lines(&ops(&lost)), own);
    let mut broken = comments(&[&emf[..40], &[0; 60]].concat(), 60);
    broken.push(line_to(50, 25));
    assert_eq!(lines(&ops(&broken)), own);
    // One that says that it is longer than the record that it is in.
    let mut long = records.clone();
    long[0][6 + 26..6 + 30].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(lines(&ops(&long)), own);
}

/// An object of the equation editor can be empty, and no placeholder stands for that.
#[test]
fn a_picture_with_nothing_in_it_is_empty() {
    assert_eq!(ops(&[]), []);
}

#[test]
fn a_file_that_is_no_picture_is_none() {
    let good = file(placeable([0, 0, 100, 50]), &[line_to(9, 9)]);
    assert!(parse(&good).is_some());
    for at in [22, 24] {
        let mut bad = good.clone();
        bad[at] = 7;
        assert!(parse(&bad).is_none(), "byte {at}");
    }
    // No box and no window.
    assert!(parse(&file(Vec::new(), &[line_to(9, 9)])).is_none());
    assert!(parse(&file(Vec::new(), &[short(0x020C, &[0, 5])])).is_none());
    assert!(parse(b"W").is_none() && parse(&[]).is_none());
}

/// Whatever is cut off or wrong in a file, the rest of it is drawn or nothing is.
#[test]
fn a_broken_file_does_no_harm() {
    let mut records = vec![font(b"Arial", 128, 900), text(b"\x83\x41b\x83", 6, &[1, 2, 3, 4]), record(0x0F43, &[words(&[0x0020, 0x00CC, 0, 2, 2, 0, 0, 10, 20, 6, 5]), bitmap(8)].concat())];
    records.extend(comments(&synth_emf(), 100));
    records.extend([short(0x0538, &[2, 2, 2, 1, 2, 3, 4, 5, 6, 7, 8]), short(0x0410, &[1, 5, 1, 2]), line_to(9, 9)]);
    let good = file(placeable([0, 0, 100, 50]), &records);
    let draw = |bytes: &[u8]| {
        if let Some(pic) = parse(bytes) {
            pic.text_fonts();
            render::paint(&pic, &RecordingPainter::default(), &FontCache::new(), 0.0, 0.0, 200.0, 100.0).unwrap();
        }
    };
    for end in 0..good.len() {
        draw(&good[..end]);
    }
    for at in 0..good.len() {
        for wrong in [0, 1, 0x7F, 0x80, 0xFF] {
            let mut bad = good.clone();
            bad[at] = wrong;
            draw(&bad);
        }
    }
}

/// The counts of a file are only as large as what is there.
#[test]
fn a_count_beyond_the_record_leaves_it_out() {
    let after = |record: Vec<u8>| lines(&ops(&[record, line_to(50, 25)]));
    let own = [((0.0, 0.0), (100.0, 50.0))];
    for function in [0x0324, 0x0325, 0x0538, 0x0521] {
        assert_eq!(after(short(function, &[-1, 1, 1])), own, "{function:#x}");
    }
    assert_eq!(after(short(0x0538, &[1, -1, 1])), own);
    assert_eq!(after(short(0x0A32, &[0, 0, -1, 0])), own);
    // A bitmap whose header says that it is larger than the file.
    let mut huge = bitmap(24);
    huge[..4].fill(0xFF);
    assert_eq!(after(record(0x0F43, &[words(&[0x0020, 0x00CC, 0, 2, 2, 0, 0, 10, 20, 6, 5]), huge].concat())), own);
    // A scale of nothing, or one after the other out of all bounds.
    let scales = vec![short(0x0412, &[1, 32767, 1, 32767]); 20].concat();
    assert_eq!(after(short(0x0412, &[0, 1, 0, 1])), own);
    assert_eq!(lines(&ops(&[scales, line_to(0, 0)])).len(), 1);
}

/// Neither the numbers of the objects nor the records of a picture take more than their share.
#[test]
fn a_picture_of_many_records_takes_only_so_much() {
    let pen = record(0x02FA, &words(&[0, 1, 0, 1, 0]));
    let many = file(placeable([0, 0, 100, 50]), &vec![pen.clone(); 70_000]);
    let pic = parse(&many).expect("a picture");
    assert_eq!(pic.records.len(), 65_536);
    let mut left = 1000 * size_of::<EmrRecord>();
    assert_eq!(crate::emf::parse(&many, &mut left).expect("a picture").records.len(), 1000);
    assert_eq!(left, 0);
    // One object dropped and made again, over and over, with all the others there.
    let again = [short(0x01F0, &[0]), pen.clone()].concat();
    let busy = file(placeable([0, 0, 100, 50]), &[vec![pen; 65_536].concat(), again.repeat(200_000)]);
    let started = processor_seconds();
    assert_eq!(parse(&busy).expect("a picture").records.len(), 465_536);
    let took = processor_seconds() - started;
    assert!(took < 5.0, "{took} s");
    // What each record of a file is at most.
    assert!(size_of::<EmrRecord>() * 1_000_000 < MAX_BYTES);
}
