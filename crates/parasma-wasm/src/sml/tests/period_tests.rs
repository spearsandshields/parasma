//! The rules for dates in one of ten periods around today (§18.3.1.10 `@timePeriod`, §18.18.82).

use crate::field::DateTime;
use crate::sml::model::serial_of;
use crate::sml::SmlRenderer;

use super::calibri_font_cache;
use super::look_tests::views;
use super::rule_formula_tests::workbook;
use super::rule_tests::{cells, ground, newer_rules, rule, text, GREEN, RED};

type Day = (i32, u32, u32);

const PERIODS: [&str; 10] =
    ["yesterday", "today", "tomorrow", "last7Days", "lastWeek", "thisWeek", "nextWeek", "lastMonth", "thisMonth", "nextMonth"];

/// A rule that makes the cells of one row red whose dates are in a period.
fn red(row: usize, period: &str) -> String {
    rule(&format!("A{row}:J{row}"), &format!(r#"type="timePeriod" timePeriod="{period}" dxfId="0" priority="1""#), &[])
}

/// One that makes them green whatever they hold, where no stronger one keeps it off.
fn green(row: usize) -> String {
    rule(&format!("A{row}:J{row}"), r#"type="expression" dxfId="1" priority="2""#, &["TRUE"])
}

/// The rows of a sheet, each with the same cells, and then its rules.
fn alike(rows: usize, contents: &[Option<(&str, &str)>], rules: &str) -> String {
    format!("<sheetData>{}</sheetData>{rules}", (1..=rows).map(|row| cells(row, contents)).collect::<String>())
}

/// Which of the first cells of each row are red (`#`) and which are green (`+`), on the grid and on
/// paper, whose last cell is written.
#[track_caller]
fn check(r: &SmlRenderer, expected: &[&str], what: &str) {
    let fc = calibri_font_cache();
    let sign = |color: &str| if color == RED { '#' } else if color == GREEN { '+' } else { '.' };
    for (view, name) in views(r, &fc).iter().zip(["grid", "paper"]) {
        for (row, expected) in (1..).zip(expected) {
            let shown: String = (1..=expected.len() as u32).map(|col| sign(ground(view, col, row))).collect();
            assert_eq!(shown, *expected, "{what}, row {row} on {name}");
        }
    }
}

fn now((year, month, day): Day) -> DateTime {
    DateTime { year, month, day, hour: 23, minute: 30, second: 0 }
}

/// The first and the last day of each period, for days near the ends of a week, a month and a
/// year, and in a leap year.
#[test]
fn a_period_has_a_first_and_a_last_day() {
    let days: [(Day, [(Day, Day); 10]); 5] = [
        // A Thursday, the day on which Excel for Mac was asked.
        ((2026, 12, 24), [
            ((2026, 12, 23), (2026, 12, 23)), ((2026, 12, 24), (2026, 12, 24)), ((2026, 12, 25), (2026, 12, 25)), ((2026, 12, 18), (2026, 12, 24)),
            ((2026, 12, 13), (2026, 12, 19)), ((2026, 12, 20), (2026, 12, 26)), ((2026, 12, 27), (2027, 1, 2)),
            ((2026, 11, 1), (2026, 11, 30)), ((2026, 12, 1), (2026, 12, 31)), ((2027, 1, 1), (2027, 1, 31)),
        ]),
        // A Saturday.
        ((2027, 1, 2), [
            ((2027, 1, 1), (2027, 1, 1)), ((2027, 1, 2), (2027, 1, 2)), ((2027, 1, 3), (2027, 1, 3)), ((2026, 12, 27), (2027, 1, 2)),
            ((2026, 12, 20), (2026, 12, 26)), ((2026, 12, 27), (2027, 1, 2)), ((2027, 1, 3), (2027, 1, 9)),
            ((2026, 12, 1), (2026, 12, 31)), ((2027, 1, 1), (2027, 1, 31)), ((2027, 2, 1), (2027, 2, 28)),
        ]),
        // A Sunday.
        ((2028, 1, 30), [
            ((2028, 1, 29), (2028, 1, 29)), ((2028, 1, 30), (2028, 1, 30)), ((2028, 1, 31), (2028, 1, 31)), ((2028, 1, 24), (2028, 1, 30)),
            ((2028, 1, 23), (2028, 1, 29)), ((2028, 1, 30), (2028, 2, 5)), ((2028, 2, 6), (2028, 2, 12)),
            ((2027, 12, 1), (2027, 12, 31)), ((2028, 1, 1), (2028, 1, 31)), ((2028, 2, 1), (2028, 2, 29)),
        ]),
        // A Tuesday.
        ((2028, 2, 29), [
            ((2028, 2, 28), (2028, 2, 28)), ((2028, 2, 29), (2028, 2, 29)), ((2028, 3, 1), (2028, 3, 1)), ((2028, 2, 23), (2028, 2, 29)),
            ((2028, 2, 20), (2028, 2, 26)), ((2028, 2, 27), (2028, 3, 4)), ((2028, 3, 5), (2028, 3, 11)),
            ((2028, 1, 1), (2028, 1, 31)), ((2028, 2, 1), (2028, 2, 29)), ((2028, 3, 1), (2028, 3, 31)),
        ]),
        // A Friday, with the last week of the year before.
        ((2100, 1, 1), [
            ((2099, 12, 31), (2099, 12, 31)), ((2100, 1, 1), (2100, 1, 1)), ((2100, 1, 2), (2100, 1, 2)), ((2099, 12, 26), (2100, 1, 1)),
            ((2099, 12, 20), (2099, 12, 26)), ((2099, 12, 27), (2100, 1, 2)), ((2100, 1, 3), (2100, 1, 9)),
            ((2099, 12, 1), (2099, 12, 31)), ((2100, 1, 1), (2100, 1, 31)), ((2100, 2, 1), (2100, 2, 28)),
        ]),
    ];
    for (head, date1904) in [("", false), (r#"<workbookPr date1904="1"/>"#, true)] {
        for (today, spans) in days {
            let sheet: String = (1..).zip(spans).map(|(row, (first, last))| {
                let start = |(year, month, day)| serial_of(DateTime { year, month, day, hour: 0, minute: 0, second: 0 }, date1904);
                // The last minute of the day before, the first day, the last minute of the last
                // one, and the day after.
                let edges = [start(first) - 1.0 / 1440.0, start(first), start(last) + 1439.0 / 1440.0, start(last) + 1.0].map(|serial| serial.to_string());
                cells(row, &edges.each_ref().map(|serial| Some(("n", serial.as_str()))))
            }).collect();
            let rules: String = (1..).zip(PERIODS).map(|(row, period)| red(row, period)).collect();
            let r = workbook(head, &[format!("<sheetData>{sheet}</sheetData>{rules}")]);
            r.set_now(now(today));
            check(&r, &[".##."; 10], &format!("{today:?} {head}"));
        }
    }
}

/// Any number is a date, and so is a text that is one. An empty cell is day 0, and nothing else is
/// a day of a period, nor stands before a weaker rule. A text that could be a date does.
#[test]
fn what_is_no_date_is_in_no_period() {
    let contents = [
        Some(("n", "46380")), text("46380"), None, Some(("n", "-46380")), Some(("n", "3000000")), Some(("b", "1")), text("today"), Some(("e", "#N/A")),
        text("12/24/2026"), Some(("n", "0")),
    ];
    let rules: String = (1..).zip(PERIODS).map(|(row, period)| red(row, period) + &green(row)).collect();
    let r = workbook("", &[alike(10, &contents, &rules)]);
    r.set_now(now((2026, 12, 24)));
    let (out, within) = ("++++++++.+", "##++++++.+");
    check(&r, &[out, within, out, within, out, within, out, out, within, out], "on the day");
    // Nobody knows without the day, but for what has none, or no month.
    let expected: Vec<_> = PERIODS.map(|period| if period.ends_with("Month") { "...++.++.." } else { "......++.." }).into();
    check(&workbook("", &[alike(10, &contents, &rules)]), &expected, "without a day");
}

/// They have their place among the other rules, from both parts of the file, and `@timePeriod`
/// says what is asked, not the formula beside it.
#[test]
fn a_period_counts_with_the_other_rules() {
    let contents = [Some(("n", "46379")), Some(("n", "46380")), Some(("n", "46381"))];
    let is = |attributes: &str| rule("A1:C1", &format!(r#"type="timePeriod" {attributes}"#), &["A1&gt;0"]);
    let newer = |attributes: &str| {
        let fill = r#"<x14:dxf><fill><patternFill><bgColor rgb="FF00FF00"/></patternFill></fill></x14:dxf>"#;
        newer_rules(&[("A1:C1", &format!(r#"<x14:cfRule type="timePeriod" {attributes}><xm:f>A1&gt;0</xm:f>{fill}</x14:cfRule>"#))])
    };
    let ask = |rules: &str, expected: &str| {
        let r = workbook("", &[alike(1, &contents, rules)]);
        r.set_now(now((2026, 12, 24)));
        check(&r, &[expected], rules);
    };
    ask(&(is(r#"timePeriod="last7Days" dxfId="0" priority="2""#) + &is(r#"timePeriod="today" dxfId="1" priority="1""#)), "#+.");
    ask(&(is(r#"timePeriod="last7Days" dxfId="0" priority="2""#) + &newer(r#"timePeriod="thisWeek" priority="3""#)), "##+");
    ask(&(is(r#"timePeriod="last7Days" dxfId="0" priority="2""#) + &newer(r#"timePeriod="today" priority="1""#)), "#+.");
    ask(&(is(r#"timePeriod="tomorrow" priority="1" stopIfTrue="1""#) + &green(1)), "++.");
    // A period that is not known keeps a weaker rule off, and a rule without one says nothing.
    ask(&(is(r#"timePeriod="thisYear" dxfId="0" priority="1""#) + &green(1)), "...");
    ask(&(is(r#"dxfId="0" priority="1" stopIfTrue="1""#) + &green(1)), "+++");
}
