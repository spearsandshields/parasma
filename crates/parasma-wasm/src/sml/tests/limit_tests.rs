//! The rules for the first so many numbers of a range, for so many percent of them, and for
//! those above or below the average (§18.18.12, `top10` and `aboveAverage`).

use crate::sml::limit::Limit;
use crate::sml::spread::{gather, Keeps, Spread};

use super::rule_tests::{check, newer_rules, rule, text, GREEN, PAPER, RED};
use super::scale_tests::{block_of_numbers, grounds, known, numbers, sheet, workbook};

/// Checks which cells of a row meet a rule with these attributes.
fn check_all(contents: &[Option<(&str, &str)>], rules: &[(&str, &str)]) {
    check(contents, &rules.iter().map(|(attributes, met)| (*attributes, &[][..], *met)).collect::<Vec<_>>());
}

/// As Excel for Mac has it: all numbers with the last place are among the first so many, only
/// numbers count, and more places than numbers are for all of them.
#[test]
fn the_first_numbers_from_either_end() {
    let mut contents = numbers(["10", "9", "9", "8", "8", "8", "1"]).to_vec();
    contents.extend([text("text"), Some(("b", "1")), None]);
    check_all(&contents, &[
        (r#"type="top10" rank="2""#, "###......."),
        (r#"type="top10" rank="4""#, "######...."),
        (r#"type="top10" rank="9""#, "#######..."),
        (r#"type="top10" rank="2" bottom="1""#, "...####..."),
        (r#"type="top10" rank="1""#, "#........."),
        (r#"type="top10" rank="3""#, "###......."),
        (r#"type="top10" rank="1" bottom="true""#, "......#..."),
        (r#"type="top10" rank="6" bottom="1" percent="0""#, ".######..."),
        (r#"type="top10" rank="4294967295" bottom="1""#, "#######..."),
    ]);
}

/// As Excel for Mac has it: so many percent of the numbers alone, cut off to a whole number
/// of them, but one at least.
#[test]
fn so_many_percent_are_a_whole_number_of_cells() {
    let mut contents = numbers(["10", "9", "9", "8", "8", "8", "1"]).to_vec();
    contents.extend([text("text"), Some(("b", "1")), None]);
    check_all(&contents, &[
        (r#"type="top10" rank="25" percent="1""#, "#........."),
        (r#"type="top10" rank="10" percent="1""#, "#........."),
        (r#"type="top10" rank="30" percent="1" bottom="1""#, "...####..."),
        (r#"type="top10" rank="28" percent="1" bottom="1""#, "......#..."),
        (r#"type="top10" rank="29" percent="1" bottom="1""#, "...####..."),
        (r#"type="top10" rank="100" percent="1""#, "#######..."),
        (r#"type="top10" rank="4294967295" percent="1""#, "#######..."),
    ]);
}

/// A rank that is not there, or is 0, is for no number and keeps no weaker rule off.
#[test]
fn a_rule_without_a_rank_shows_nothing() {
    let weaker = rule("A1:B1", r#"type="cellIs" operator="greaterThan" dxfId="1" priority="9""#, &["0"]);
    for rank in ["", r#"rank="0""#, r#"rank="0" percent="1""#, r#"rank="-1""#, r#"rank="many""#] {
        let first = rule("A1:B1", &format!(r#"type="top10" dxfId="0" priority="1" stopIfTrue="1" {rank}"#), &[]);
        let r = workbook(&[sheet(&[&numbers(["1", "2"])], &(first + &weaker))]);
        assert_eq!(grounds(&r, 2, 1), [[GREEN; 2]], "{rank}");
    }
}

/// As Excel for Mac has it: the average of the numbers alone.
#[test]
fn numbers_on_either_side_of_the_average() {
    let mut contents = numbers(["1", "2", "3", "4", "5"]).to_vec();
    contents.extend([text("9"), Some(("b", "1")), None]);
    check_all(&contents, &[
        (r#"type="aboveAverage""#, "...##..."),
        (r#"type="aboveAverage" aboveAverage="0""#, "##......"),
        (r#"type="aboveAverage" equalAverage="1""#, "..###..."),
        (r#"type="aboveAverage" aboveAverage="false" equalAverage="true""#, "###....."),
        (r#"type="aboveAverage" aboveAverage="1" stdDev="0""#, "...##..."),
    ]);
}

/// The deviation of all numbers, as Excel for Mac has it: that of a sample is 4.44 for the
/// first five here, and the greatest of them, 4.2 over their average, would not meet the rule.
#[test]
fn numbers_some_deviations_from_the_average() {
    check_all(&numbers(["10", "10", "17", "18", "19"]), &[
        (r#"type="aboveAverage" stdDev="1""#, "....#"),
        (r#"type="aboveAverage" stdDev="1" aboveAverage="0""#, "##..."),
        (r#"type="aboveAverage" stdDev="2""#, "....."),
        (r#"type="aboveAverage" stdDev="-1""#, "..###"),
    ]);
    check_all(&numbers(["-10", "-10", "-17", "-18", "-19"]), &[(r#"type="aboveAverage" stdDev="1" aboveAverage="0""#, "....#")]);
    // Their average is 5 and their deviation 2, so 3 and 7 would be at the limit.
    check_all(&numbers(["2", "4", "4", "4", "5", "5", "7", "9"]), &[
        (r#"type="aboveAverage" stdDev="1""#, ".......#"),
        (r#"type="aboveAverage" stdDev="1" equalAverage="1""#, "......##"),
        (r#"type="aboveAverage" stdDev="2""#, "........"),
        (r#"type="aboveAverage" stdDev="2" equalAverage="1""#, ".......#"),
        (r#"type="aboveAverage" stdDev="1" aboveAverage="0""#, "#......."),
    ]);
}

/// Which of the numbers meet the rule with these attributes.
fn met(numbers: &[f64], attributes: &str) -> Vec<bool> {
    let row = |numbers: &[f64]| format!("<row>{}</row>", numbers.iter().map(|number| format!("<c><v>{number}</v></c>")).collect::<String>());
    let r = workbook(&[format!("<sheetData>{}</sheetData>", numbers.chunks(100).map(row).collect::<String>())]);
    let mut spreads = [Spread::new(Keeps::Numbers)];
    let all = crate::sml::merges::parse_merge_ref("A1:XFD1048576").expect("an area");
    gather(&r.indexes[0], &[], false, vec![(all, 0)], &mut spreads);
    let limit = Limit::read(&format!("<cfRule {attributes}/>")).expect("a limit");
    let ends = limit.ends(&spreads[0]).expect("numbers");
    numbers.iter().map(|number| limit.holds(&ends, *number)).collect()
}

/// A number that is the average is neither above nor below it, however many there are and
/// whichever way the digits of their sum went.
#[test]
fn the_last_digits_of_a_sum_do_not_count() {
    let (above, below) = (r#"type="aboveAverage""#, r#"type="aboveAverage" aboveAverage="0""#);
    let ups = |numbers: &[f64]| [above, below].map(|rule| met(numbers, rule).iter().map(|met| if *met { '#' } else { '.' }).collect::<String>());
    for number in [0.1, 0.7, 1.1, 1e-300, 123_456.789, 1e300] {
        for count in [3, 10, 20_000] {
            assert_eq!(ups(&vec![number; count]), [(); 2].map(|()| ".".repeat(count)), "{count} times {number}");
        }
    }
    assert_eq!(ups(&[0.1, 0.2, -0.3, 0.0]), ["##..", "..#."], "their average is 0");
    assert_eq!(ups(&[1000.1, -1000.2, 0.4, 0.1]), ["#.#.", ".#.."], "their average is 0.1");
    // As far below as above, one after the other, and each time the average itself.
    let around: Vec<_> = (0..8_000).flat_map(|n| [-0.01, 0.01, 0.0].map(|step| 1250.1 + step * f64::from(n))).collect();
    let is_average = |met: &[bool]| met.chunks(3).any(|three| three[2]);
    assert_eq!([above, below].map(|rule| is_average(&met(&around, rule))), [false; 2]);
    assert_eq!([above, below].map(|rule| met(&around, rule).iter().filter(|met| **met).count()), [7_999; 2]);
    // Two that differ in the last digits only have one rank.
    assert_eq!(met(&[0.3, 0.1 + 0.2, 0.2], r#"type="top10" rank="1""#), [true, true, false]);
    assert_eq!(met(&[-0.3, -0.1 - 0.2, -0.2], r#"type="top10" rank="1" bottom="1""#), [true, true, false]);
}

/// Neither their sum nor the squares of how far they are apart would be numbers.
#[test]
fn the_largest_numbers_have_an_average_too() {
    let most = f64::MAX;
    assert_eq!(met(&[most, most, most], r#"type="aboveAverage""#), [false; 3]);
    assert_eq!(met(&[most, most, -most, -most, 1.0], r#"type="aboveAverage" equalAverage="1""#), [true, true, false, false, true]);
    assert_eq!(met(&[most, most, most, -most], r#"type="aboveAverage" stdDev="1""#), [false; 4]);
    assert_eq!(met(&[most, most, most, -most], r#"type="aboveAverage" stdDev="1" aboveAverage="0""#), [false, false, false, true]);
    assert_eq!(met(&[1e200, 2e200, 3e200, 9e200], r#"type="aboveAverage" stdDev="1""#), [false, false, false, true]);
    assert_eq!(met(&[1e-200, 2e-200, 3e-200, 9e-200], r#"type="aboveAverage" stdDev="1""#), [false, false, false, true]);
    for deviations in [i32::MIN, i32::MAX] {
        let above = met(&[most, -most], &format!(r#"type="aboveAverage" stdDev="{deviations}""#));
        assert_eq!(above, [deviations < 0; 2], "{deviations}");
    }
    assert_eq!(met(&[most, 1.0], r#"type="top10" rank="1""#), [true, false]);
    assert_eq!(met(&[most, 1.0], r#"type="top10" rank="2" bottom="1""#), [true, true]);
}

/// All areas of a rule are one range, in which each cell counts once.
#[test]
fn the_areas_of_such_a_rule_are_one() {
    let shown = |sqref: &str, attributes: &str| {
        let more = rule(sqref, &format!(r#"dxfId="0" priority="1" {attributes}"#), &[]);
        grounds(&workbook(&[sheet(&[&numbers(["1", "2", "3", "4", "10"])], &more)]), 5, 1).remove(0)
    };
    // A third of the numbers is one of five and two of six.
    for sqref in ["A1:E1", "E1 A1:C1 C1:E1 D1", "E1 A1:D1"] {
        assert_eq!(shown(sqref, r#"type="top10" rank="34" percent="1""#), [PAPER, PAPER, PAPER, PAPER, RED], "{sqref}");
        assert_eq!(shown(sqref, r#"type="aboveAverage""#), [PAPER, PAPER, PAPER, PAPER, RED], "{sqref}");
    }
    // The 10 is in none.
    assert_eq!(shown("A1:B1 C1:D1", r#"type="aboveAverage""#), [PAPER, PAPER, RED, RED, PAPER]);
}

/// Such a rule counts with the others by its priority, in whichever part of the file it
/// stands, and stops weaker ones where a cell meets it.
#[test]
fn a_limit_counts_with_the_other_rules() {
    let row = numbers(["1", "2", "9"]);
    let weaker = rule("A1:C1", r#"type="cellIs" operator="greaterThan" dxfId="1" priority="5""#, &["1"]);
    let look = |blocks: String| {
        let r = workbook(&[sheet(&[&row], &blocks)]);
        let page = r.paginate_all(&super::calibri_font_cache()).swap_remove(0);
        let colors: Vec<_> = page.cells.iter().map(|cell| cell.look.font.color.clone()).collect();
        (grounds(&r, 3, 1).remove(0), colors)
    };
    let (blue, black) = ("#0000FF", "#000000");
    let top = |more: &str| rule("A1:C1", &format!(r#"type="top10" rank="1" dxfId="0" {more}"#), &[]);
    let expect = |grounds: [&str; 3], colors: [&str; 3]| (grounds.map(String::from).to_vec(), colors.map(String::from).to_vec());
    assert_eq!(look(weaker.clone() + &top(r#"priority="1""#)), expect([PAPER, GREEN, RED], [black, blue, blue]));
    assert_eq!(look(weaker.clone() + &top(r#"priority="9""#)), expect([PAPER, GREEN, GREEN], [black, blue, blue]));
    assert_eq!(look(weaker.clone() + &top(r#"priority="1" stopIfTrue="1""#)), expect([PAPER, GREEN, RED], [black, blue, black]));
    let dxf = r#"<x14:dxf><fill><patternFill><bgColor rgb="FF00FFFF"/></patternFill></fill></x14:dxf>"#;
    let newer = newer_rules(&[("A1:C1", &format!(r#"<x14:cfRule type="aboveAverage" priority="1">{dxf}</x14:cfRule>"#))]);
    assert_eq!(look(weaker + &newer), expect([PAPER, GREEN, "#00FFFF"], [black, blue, blue]));
}

/// A formula without a result in the file could be any number, and move any rank and the
/// average. No number is known to meet the rule then, and weaker ones stay away from it.
#[test]
fn one_number_that_is_not_known_makes_all_of_them_so() {
    let weaker = rule("A1:D1", r#"type="notContainsBlanks" dxfId="1" priority="9""#, &[]);
    for attributes in [r#"type="top10" rank="1""#, r#"type="top10" rank="50" percent="1" bottom="1""#, r#"type="aboveAverage""#, r#"type="aboveAverage" stdDev="1""#] {
        let first = rule("A1:D1", &format!(r#"{attributes} dxfId="0" priority="1""#), &[]);
        let shown = |third| {
            let r = workbook(&[sheet(&[&[Some(("n", "1")), Some(("n", "2")), third, text("a")]], &(first.clone() + &weaker))]);
            grounds(&r, 4, 1).remove(0)
        };
        assert_eq!(shown(Some(("n", "<f>B1</f>"))), [PAPER, PAPER, PAPER, GREEN], "{attributes}");
        assert!(shown(Some(("n", "<f>B1</f><v>3</v>"))).contains(&RED.to_string()), "{attributes}");
    }
}

/// These rules keep the numbers, as a percentile does. The ones past the limit are not known.
#[test]
fn a_pass_keeps_only_so_many_numbers_for_limits() {
    let most = (1 << 23) / 10_000;
    let many = |count: usize| {
        let rule = |n: usize| match n % 3 {
            0 => format!(r#"<cfRule type="top10" rank="{n}" priority="{n}"/>"#),
            1 => format!(r#"<cfRule type="aboveAverage" priority="{n}"/>"#),
            _ => format!(r#"<cfRule type="aboveAverage" stdDev="2" priority="{n}"/>"#),
        };
        format!(r#"<conditionalFormatting sqref="A1:J1000">{}</conditionalFormatting>"#, (1..=count).map(rule).collect::<String>())
    };
    let found = known(&block_of_numbers(&many(most + 10)));
    assert_eq!((found.len(), found.iter().take_while(|known| **known).count()), (most + 10, most));
    assert!(found[most..].iter().all(|known| !known));
}
