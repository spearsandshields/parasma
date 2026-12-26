//! Dates, times, fractions and exponents. The texts are what Excel for Mac shows, or
//! what Excel stored for the function `TEXT` in public test workbooks, where the
//! comment does not say otherwise.

use super::*;

fn shown(n: f64, code: &str, date1904: bool) -> String {
    let format = NumberFormat::parse(code).with_1904(date1904);
    written(&RawValue::Number(n), Some(&format), GENERAL_CHARS).unwrap_or("####".into())
}

/// Every `(value, code, text)` in the 1900 date system.
fn all(cases: &[(f64, &str, &str)]) {
    for (n, code, text) in cases {
        assert_eq!(shown(*n, code, false), *text, "{code} of {n}");
    }
}

#[test]
fn elapsed_time_counts_on() {
    all(&[
        (1.5, "[h]:mm", "36:00"),
        (0.0432407, "[mm]:ss", "62:16"),
        (0.0432384259, "[ss].00", "3735.80"),
        (45292.75, "[h]:mm:ss", "1087026:00:00"),
        (3.14159, "[h]:m:s.000", "75:23:53.376"),
        (3.14159, "[mm]:ss.0", "4523:53.4"),
        (0.0, "[hh]:mm:ss.0", "00:00:00.0"),
        // A unit without brackets counts on too, after one that has them.
        (3.14159, "s:m\" @ hour \"[hh]", "53:23 @ hour 75"),
        (3.14159, "[h]\" [yes, \"h\"] hours and \"mm:ss", "75 [yes, 75] hours and 23:53"),
        (0.0, "[s]\" [yes, \"ss\"] seconds\"", "0 [yes, 00] seconds"),
    ]);
}

#[test]
fn m_is_minutes_beside_an_hour_or_a_second() {
    all(&[
        (0.04375, "mm:ss", "03:00"),
        (0.5, "mm:ss.0", "00:00.0"),
        (0.69, "hh\"h \"mm\"m\"", "16h 33m"),
        (0.69, "h \"o'clock\" m", "16 o'clock 33"),
        (45325.75, "d/m/yy h:mm", "3/2/24 18:00"),
        (45292.75, "yyyy\\-mm\\-dd\\Thh:mm", "2024-01-01T18:00"),
        // The name of a month is never minutes. Not measured.
        (45292.75, "h mmm", "18 Jan"),
    ]);
}

#[test]
fn names_and_halves_of_the_day() {
    all(&[
        (45292.0, "mmmmm", "J"),
        (45292.0, "mmmm", "January"),
        (45292.0, "ddd d", "Mon 1"),
        (45292.0, "y", "24"),
        (45292.0, "yyy", "2024"),
        (45292.0, "e", "2024"),
        (45292.0, "[$-F800]dddd, mmmm dd, yyyy", "Monday, January 1, 2024"),
        (0.69, "h:mm A/P", "4:33 P"),
        (0.69, "h:mm a/p", "4:33 p"),
        (0.69, "h am/pm", "4 PM"),
        (0.03, "hh:mm AM/PM", "12:43 AM"),
        // An `e` is a year in a date alone, and `ggg` the name of an era (§18.8.31). Not
        // measured.
        (45292.0, "e-m-d", "2024-1-1"),
        (45292.0, "ggge\"年\"m\"月\"", "2024年1月"),
        (45292.0, "ee/m", "24/1"),
        (5.0, "0.00 Euro", "5.00 Euro"),
        (5.0, "0 g", "5 g"),
    ]);
}

/// The value is rounded to the last second that shows, and cut there.
#[test]
fn a_time_is_rounded_to_a_second() {
    all(&[
        (0.9999, "h:mm", "23:59"),
        (0.99999, "h:mm:ss", "23:59:59"),
        (0.999999, "h:mm:ss", "0:00:00"),
        (45292.9999, "yyyy-mm-dd h:mm", "2024-01-01 23:59"),
        (45292.999999, "yyyy-mm-dd h:mm:ss", "2024-01-02 0:00:00"),
        (1.0032134017094, "hh:mm:ss.000", "00:04:37.638"),
        (1.0032134017094, "hh:mm:ss.0", "00:04:37.6"),
        (1.0032134017094, "hh:mm:ss", "00:04:38"),
        // Not measured: the day alone is the one that stands beside the time.
        (45292.999999, "yyyy-mm-dd", "2024-01-02"),
        (2958465.999999, "yyyy-mm-dd h:mm:ss", "####"),
    ]);
}

#[test]
fn the_first_and_the_last_days() {
    all(&[
        (0.0, "yyyy-mm-dd", "1900-01-00"),
        (0.0, "ddd", "Sat"),
        (1.0, "ddd", "Sun"),
        (59.0, "yyyy-mm-dd", "1900-02-28"),
        (60.0, "yyyy-mm-dd", "1900-02-29"),
        (61.0, "yyyy-mm-dd ddd", "1900-03-01 Thu"),
        (2958465.0, "yyyy-mm-dd", "9999-12-31"),
        (2958466.0, "yyyy-mm-dd", "####"),
        (-1.0, "yyyy-mm-dd", "####"),
        (-0.5, "h:mm", "####"),
    ]);
    let dates_of_1904 = [
        (0.0, "yyyy-mm-dd", "1904-01-01"),
        (0.0, "ddd", "Fri"),
        (43830.0, "yyyy-mm-dd", "2024-01-01"),
        (2957003.0, "yyyy-mm-dd", "9999-12-31"),
        (2957004.0, "yyyy-mm-dd", "####"),
        (-1.0, "yyyy-mm-dd", "-1904-01-02"),
        (-0.085462962962963, "[h]:mm:ss", "-2:03:04"),
        (0.5, "h:mm", "12:00"),
    ];
    for (n, code, text) in dates_of_1904 {
        assert_eq!(shown(n, code, true), text, "{code} of {n}");
    }
}

/// The parser counts the years one by one.
#[test]
fn the_calendar_is_that_of_the_parser() {
    for day in (1..120).chain((120..END_OF_DATES).step_by(1009)).chain(END_OF_DATES - 800..END_OF_DATES) {
        let (year, month, date) = date_of(day);
        assert_eq!(ooxml_sml::workbook::excel_date_to_ymd(f64::from(day)), Some((year as i32, month, date)), "{day}");
        // The 29 February 1900 is the 1 March there.
        assert_eq!(day_at(year, month, date), if day == 60 { 61 } else { day });
    }
}

#[test]
fn fractions() {
    all(&[
        (5.25, "# ?/?", "5 1/4"),
        (5.3, "# ??/??", "5  3/10"),
        (1234.5, "# ??/??", "1234  1/2 "),
        (0.5, "?/?", "1/2"),
        (3.0, "# ?/?", "3    "),
        (0.375, "# ?/8", " 3/8"),
        (-23.75, "#:#/#", "-23:3/4"),
        // Without a whole number the text after it goes, or is blank beside a `?`.
        (0.75, "#:#/#", "3/4"),
        (0.75, "#:?/#", " 3/4"),
        (0.75, "0:#/#", "0:3/4"),
        (0.0, "#:#/#", "0"),
        (0.0, "?:0/#", "0:0/1"),
        (0.0, "#:0/#", "0/1"),
        (1.0, "0:?/0", "1    "),
        (23.75, "#:? ?0#/000", "2:3  03/004"),
        // No place for a whole number.
        (-3.75, "#/#", "-15/4"),
        // Not measured: rounded up to a whole number, a number below with more digits,
        // and the texts of the same length. 0.456 is 1/2 in Microsoft's own examples.
        (2.99, "# ?/?", "3    "),
        (2.99, "# ?/8", "3    "),
        (-0.01, "# ?/?", "0    "),
        (123.456, "# ?/?", "123 1/2"),
        (123.456, "# ??/??", "123 26/57"),
        (123.456, "# ???/???", "123  57/125"),
        (123.456, "# ??/16", "123  7/16"),
        (0.0, "# ??/16", "0      "),
        (1234.5, "#,##0 ?/?", "1,234 1/2"),
        // Two slashes are no fraction.
        (12312024.0, "00/00/0000", "12/31/2024"),
        (5.0, "0 $/t", "5 $/t"),
    ]);
}

#[test]
fn exponents() {
    all(&[
        (12200000.0, "0.00E+00", "1.22E+07"),
        (12200000.0, "##0.0E+0", "12.2E+6"),
        (0.00012, "0E-0", "1E-4"),
        (0.0, "0.00E+00", "0.00E+00"),
        (0.0, "##0.0E+0", "000.0E+0"),
        (1234.5, "##0.0E+0", "1.2E+3"),
        (123456.789, "####.####e-#", "12.3457e4"),
        (123456.789, "#,######.####e+#", "123,456.789e+0"),
        (0.0000123456789, "???????.????e+?", "    123.4568e-7"),
        (-1.2345678e142, "0.0E+0000", "-1.2E+0142"),
        (0.0, "#.#E+???", "0.E+  0"),
        // A percent sign and a comma do not move the point.
        (123456.789, "#%e-#,", "1%e5"),
        // The sign stands at the digits.
        (123456.789, "|#.#|e+|#|", "|1.2|e|+5|"),
        // Not measured: rounded up to one more digit, and no place before the point.
        (9.996, "0.00E+00", "1.00E+01"),
        (999.96, "##0.0E+0", "1.0E+3"),
        (1234.5, ".00E+00", ".12E+04"),
        (1e-308, "0E+0", "1E-308"),
    ]);
}

#[test]
fn a_negative_number_that_shows_as_zero_has_no_sign() {
    all(&[
        (-0.4, "0", "0"),
        (-0.001, "0.00", "0.00"),
        (-0.4, "0;(0)", "(0)"),
        (-0.001, "0%", "0%"),
        (-0.4, "#,##0_);(#,##0)", "(0)"),
        (-0.5, "0", "-1"),
    ]);
}

#[test]
fn one_section_keeps_the_sign_whatever_its_condition() {
    all(&[(-11.0, "[<-10]#\" Wow\"", "-11 Wow"), (-10.0, "[=-10]#\" Wow\"", "-10 Wow"), (123.45, "0,0.00%%", "1,234,500.00%%")]);
}

/// The ids 27 to 36 and 50 to 58 are dates, 45 to 48 times and exponents. The year of
/// a date without names has four digits here, and two on the Mac that was asked.
#[test]
fn built_in_ids() {
    let shown = |id: u32, n: f64| shown(n, &resolve_format_code(id, []).unwrap(), false);
    for id in (27..=31).chain([14, 36]).chain(50..=58) {
        assert_eq!(shown(id, 45292.75), "1/1/2024", "{id}");
    }
    for id in 32..=35 {
        assert_eq!(shown(id, 45292.75), "18:00:00", "{id}");
    }
    let others = [(11, "1.23E+03"), (12, "1234 1/2"), (13, "1234  1/2 "), (37, "1,235 "), (39, "1,234.50 "), (46, "29628:00:00"), (47, "00:00.0"), (48, "1.2E+3")];
    for (id, text) in others {
        assert_eq!(shown(id, 1234.5), text, "{id}");
    }
}
