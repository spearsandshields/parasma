//! Number formats, shared by spreadsheet cells and chart labels (chart
//! `numFmt`, §21.2.2.121, uses the same codes).
//!
//! [`NumberFormat::parse`] reads a format code (§18.8.31) once and
//! [`NumberFormat::apply`] writes any number of values with it. The answer is in
//! parts, because two things a code can ask for depend on the font and the
//! column: a space as wide as a character (`_x`) and a character repeated to
//! fill the cell (`*x`). A cell is drawn from the parts (`sml/fit.rs`).
//! [`Formatted::text`] is the answer as plain text, to copy, to search and for
//! the labels of a chart.
//!
//! Read: the four sections and their conditions, colours, `[$…]`, quoted and
//! escaped text, `0 # ?`, decimals, thousands and scaling commas, `%`, `@`,
//! `General`, fractions, exponents, dates, times and elapsed time, in the 1900
//! and the 1904 date system.
//!
//! What the standard leaves open is as measured in Excel for Mac, and as in the
//! results that Excel stored in public test workbooks for the function `TEXT`.
//!
//! Declared: the names of months and days are English, and all years Gregorian. So
//! the name of an era (`ggg`) does not show, and other calendars (`b2`), the East
//! Asian names of days (`aaa`) and of half days, and `[DBNum1]` are not read.

use std::borrow::Cow;

use ooxml_sml::workbook::builtin_format_code;

/// A raw cell value, value-kind tagged, as the model hands it to the formatter.
/// Numbers carry the raw serial (a date is just a number until a date format
/// code interprets it).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RawValue<'a> {
    Number(f64),
    Text(&'a str),
}

/// Resolve a cell's effective format code from its `numFmtId`: the workbook's
/// own `<numFmts>` first (§18.8.31), then the built-in table (§18.8.30).
/// `None` for an id neither has, which shows as General.
pub(crate) fn resolve_format_code<'a>(
    num_fmt_id: u32,
    custom: impl IntoIterator<Item = (u32, &'a str)>,
) -> Option<String> {
    if let Some((_, code)) = custom.into_iter().find(|(id, _)| *id == num_fmt_id) {
        return Some(code.to_string());
    }
    // The codes Excel takes from the system's region, in their en-US shape, as
    // measured in Excel for Mac. The standard does not list 5 to 8 and 41 to 44. Where
    // it has another code there is a reason to follow Excel:
    //  - 14 and 22 as `mm-dd-yy` and `m/d/yy h:mm` leave the century open. Here the
    //    year has four digits, although that Mac shows two as well.
    //  - 27 to 36 and 50 to 58 are dates and times in East Asian languages only, but a
    //    workbook does not say its language, and the number would tell a reader nothing.
    //  - 37 to 40 end in a space or in nothing. With the width of a bracket the digits
    //    stand in line with those of a negative number.
    //  - 47 as `mmss.0` runs minutes and seconds together.
    let us = match num_fmt_id {
        5 => r##""$"#,##0_);\("$"#,##0\)"##,
        6 => r##""$"#,##0_);[Red]\("$"#,##0\)"##,
        7 => r##""$"#,##0.00_);\("$"#,##0.00\)"##,
        8 => r##""$"#,##0.00_);[Red]\("$"#,##0.00\)"##,
        14 | 27..=31 | 36 | 50..=58 => "m/d/yyyy",
        22 => "m/d/yyyy h:mm",
        32..=35 => "h:mm:ss",
        37 => r"#,##0_);\(#,##0\)",
        38 => r"#,##0_);[Red]\(#,##0\)",
        39 => r"#,##0.00_);\(#,##0.00\)",
        40 => r"#,##0.00_);[Red]\(#,##0.00\)",
        41 => r##"_(* #,##0_);_(* \(#,##0\);_(* "-"_);_(@_)"##,
        42 => r##"_("$"* #,##0_);_("$"* \(#,##0\);_("$"* "-"_);_(@_)"##,
        43 => r##"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"##,
        44 => r##"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"##,
        47 => "mm:ss.0",
        _ => return builtin_format_code(num_fmt_id).map(str::to_string),
    };
    Some(us.to_string())
}

/// The most characters a cell of Excel holds, and so the most that one shows,
/// is searched for and is copied here.
pub(crate) const MAX_CELL_CHARS: usize = 32_767;

/// The start of `text` that a cell holds: [`MAX_CELL_CHARS`] characters, cut
/// between two of them.
pub(crate) fn cell_text(text: &str) -> &str {
    crate::engine::raw_xml::first_chars(text, MAX_CELL_CHARS)
}

/// `value` in `format`, or in General without one. `None` as in
/// [`NumberFormat::apply`], with `room` for a number in General.
pub(crate) fn formatted(value: &RawValue, format: Option<&NumberFormat>, room: usize) -> Option<Formatted> {
    match (format, value) {
        (Some(format), _) => format.apply(value, room),
        (None, RawValue::Number(n)) => Some(Formatted::plain(general(*n, room)?)),
        (None, RawValue::Text(text)) => Some(Formatted::plain(text.to_string())),
    }
}

/// [`formatted`] as plain text.
pub(crate) fn written(value: &RawValue, format: Option<&NumberFormat>, room: usize) -> Option<String> {
    Some(formatted(value, format, room)?.text())
}

/// `value` in `format` as plain text, to read, to search and to copy. A number
/// that the format has none for is as in General.
pub(crate) fn text_of(value: &RawValue, format: &NumberFormat) -> String {
    let formatted = written(value, Some(format), GENERAL_CHARS);
    formatted.or_else(|| written(value, None, GENERAL_CHARS)).unwrap_or_default()
}

/// A value as its format shows it, left to right.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Formatted {
    pub(crate) parts: Vec<Part>,
    /// The section's colour as a place in the palette of §18.8.27: 0 to 7 for a
    /// name (`[Red]`), 8 to 63 for a number (`[Color3]`).
    pub(crate) color: Option<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Part {
    Text(String),
    /// `_x`: a space as wide as the character.
    Pad(char),
    /// `*x`: the character as often as it fits between what is left and right
    /// of it. There is one at most.
    Fill(char),
}

impl Formatted {
    pub(crate) fn plain(text: String) -> Self {
        Formatted { parts: vec![Part::Text(text)], color: None }
    }

    /// The plain text, to search and to copy, as much as a cell holds
    /// ([`cell_text`]): a padding is one space, a filling nothing. Declared, not
    /// measured in Excel, and enough to read: ` $1,234.50 ` in an accounting
    /// format. Of a value that shows as a filling alone (`**`) it is the
    /// character once, as the cell is not empty.
    pub(crate) fn text(&self) -> String {
        let mut out = self.with_pads(|_| ' ').into_owned();
        if let ([Part::Fill(c)], true) = (&self.parts[..], out.is_empty()) {
            out.push(*c);
        }
        out.truncate(cell_text(&out).len());
        out
    }

    /// The text with `shown` in the place of each padding. With the character
    /// itself it is as wide as all parts together, before anything is filled.
    pub(crate) fn with_pads(&self, shown: fn(char) -> char) -> Cow<'_, str> {
        if let [Part::Text(text)] = &self.parts[..] {
            return Cow::Borrowed(text);
        }
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Pad(c) => out.push(shown(*c)),
                Part::Fill(_) => {}
            }
        }
        out.into()
    }

    fn push(&mut self, s: &str) {
        match self.parts.last_mut() {
            Some(Part::Text(last)) => last.push_str(s),
            _ if s.is_empty() => {}
            _ => self.parts.push(Part::Text(s.to_string())),
        }
    }

    /// Put a minus sign before all of it.
    fn negate(&mut self) {
        match self.parts.first_mut() {
            Some(Part::Text(first)) => first.insert(0, '-'),
            _ => self.parts.insert(0, Part::Text("-".to_string())),
        }
    }
}

/// A format code, read once (§18.8.31).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NumberFormat {
    code: String,
    /// One to four of them.
    sections: Vec<Section>,
    /// Whether a value can be more than a [`Part::Text`] in the colour of its font.
    pub(crate) has_parts: bool,
    /// Where the day 0 of a date is in the 1900 system: 0, or [`DAY_0_OF_1904`].
    day_0: u32,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Section {
    condition: Option<Condition>,
    color: Option<u8>,
    tokens: Vec<Token>,
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Default)]
enum Kind {
    /// No digit placeholders: text, `@` and `General`.
    #[default]
    Plain,
    Number(Digits),
    /// With so many decimals of a second.
    Date(usize),
}

/// Where the digits of a number go.
#[derive(Debug, Clone, PartialEq, Default)]
struct Digits {
    /// Placeholders before the point.
    ints: usize,
    /// Placeholders after it.
    decimals: usize,
    /// How many of `decimals` always show: those up to the last `0`.
    forced: usize,
    thousands: bool,
    /// The power of ten the number is multiplied by: 2 for each `%`, less 3 for
    /// every scaling comma.
    shift: i32,
    /// Placeholders after `E+`, of a number with an exponent.
    power: usize,
    /// Placeholders right before the `/`, of a fraction. They are not in `ints`.
    top: usize,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Literal(String),
    Pad(char),
    Fill(char),
    /// `@`
    Value,
    General,
    /// `0`, `#` or `?`
    Digit(char),
    Point,
    Comma,
    Percent,
    /// `E+` or `E-`: the letter as it is typed, and whether a plus shows.
    Power(char, bool),
    /// `/`, with the number after it as in `# ?/8`, or 0.
    Slash(u32),
    /// A run of one of `y m d h M s`, and its length. `M` stands for a `m` that
    /// means minutes.
    Date(char, usize),
    /// A `h`, `M` or `s` that counts on past the day, the hour or the minute: `[h]`.
    Elapsed(char, usize),
    /// `ggge` as it is typed: in a date, the era and the year in it.
    Year(String),
    /// `.000` after a second.
    Decimals,
    /// What the two halves of the day are called.
    HalfDay([&'static str; 2]),
}

/// `[>=1000]`: when a section applies.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Condition {
    op: &'static str,
    limit: f64,
}

impl Condition {
    fn parse(s: &str) -> Option<Self> {
        ["<=", ">=", "<>", "<", ">", "="].into_iter().find_map(|op| {
            let limit = s.strip_prefix(op)?.trim().parse().ok()?;
            Some(Condition { op, limit })
        })
    }

    fn holds(self, n: f64) -> bool {
        match self.op {
            "<=" => n <= self.limit,
            ">=" => n >= self.limit,
            "<>" => n != self.limit,
            "<" => n < self.limit,
            ">" => n > self.limit,
            _ => n == self.limit,
        }
    }

    fn only_negative(self) -> bool {
        match self.op {
            "<" => self.limit <= 0.0,
            "<=" | "=" => self.limit < 0.0,
            _ => false,
        }
    }
}

/// Excel takes no code over 255 characters. One far beyond that is a broken
/// file's, and its cells show as General.
const MAX_CODE: usize = 1024;

/// The day after the last one, 9999-12-31, in the 1900 system (§18.17.4.1).
const END_OF_DATES: u32 = 2_958_466;

/// 1904-01-01 in the 1900 system.
const DAY_0_OF_1904: u32 = 1462;

/// What `[$-F800]` stands for, whatever code follows it: the long date of the
/// system, here that of the United States as in the built-in ids.
const LONG_DATE: &str = "dddd, mmmm d, yyyy";

/// How a token shows.
enum Shown {
    /// As what was written for it.
    Written,
    /// As it is typed.
    Typed,
    /// As so many spaces.
    Blank,
    Hidden,
}

impl NumberFormat {
    pub(crate) fn parse(code: &str) -> Self {
        let chars: Vec<char> = code.chars().take(MAX_CODE + 1).collect();
        let mut sections = Vec::new();
        if code.trim().is_empty() || chars.len() > MAX_CODE {
            sections.push(Section { tokens: vec![Token::General], ..Section::default() });
        } else {
            let mut next = Some(0);
            while let Some(start) = next.filter(|_| sections.len() < 4) {
                let (section, end) = Section::read(&chars, start);
                sections.push(section);
                next = end;
            }
        }
        let has_parts = sections.iter().any(|s| s.color.is_some() || s.tokens.iter().any(|t| matches!(t, Token::Pad(_) | Token::Fill(_))));
        NumberFormat { code: code.to_string(), sections, has_parts, day_0: 0 }
    }

    /// The format with the dates of a workbook (§18.2.28) or chart (§21.2.2.38) that
    /// has the 1904 date system, if `date1904`.
    pub(crate) fn with_1904(self, date1904: bool) -> Self {
        NumberFormat { day_0: day_0(date1904), ..self }
    }

    pub(crate) fn code(&self) -> &str {
        &self.code
    }

    /// The section for text: the fourth, or else a last one that has an `@`.
    fn text_section(&self) -> Option<&Section> {
        let last = self.sections.last()?;
        (self.sections.len() == 4 || last.has(|t| matches!(t, Token::Value))).then_some(last)
    }

    /// Whether a text shows as it is, with nothing added or left out.
    pub(crate) fn keeps_text(&self) -> bool {
        self.text_section().is_none_or(|s| matches!(s.tokens[..], [Token::Value | Token::General]))
    }

    /// The colour of a text, as in [`Formatted`].
    pub(crate) fn text_color(&self) -> Option<u8> {
        self.text_section()?.color
    }

    /// Whether `n` shows as in General, with or without more around it.
    pub(crate) fn has_general(&self, n: f64) -> bool {
        self.pick(n).is_some_and(|(section, _)| section.has(|t| matches!(t, Token::General)))
    }

    /// The sections for numbers. A code of one section has it for both.
    fn number_sections(&self) -> &[Section] {
        let texts = usize::from(self.sections.len() > 1 && self.text_section().is_some());
        &self.sections[..self.sections.len() - texts]
    }

    /// The section for `n`, and whether it is for negative numbers only and so
    /// writes the sign itself. A section without a condition has the one of its
    /// place: positive, negative, and the rest.
    fn pick(&self, n: f64) -> Option<(&Section, bool)> {
        let sections = self.number_sections();
        sections.iter().enumerate().find_map(|(i, section)| {
            let condition = section.condition.or(match (i, sections.len()) {
                (0, 2) => Some(Condition { op: ">=", limit: 0.0 }),
                (0, 3) => Some(Condition { op: ">", limit: 0.0 }),
                (1, 3) => Some(Condition { op: "<", limit: 0.0 }),
                _ => None,
            });
            match condition {
                // One section is for all numbers, whatever its condition.
                Some(c) => c.holds(n).then_some((section, sections.len() > 1 && c.only_negative())),
                None => Some((section, i == 1 && sections[0].condition.is_none())),
            }
        })
    }

    /// A number in General has at most `room` characters ([`general`]). `None`
    /// is for one that the format has no text for, which shows as pound signs
    /// across the width of the cell.
    pub(crate) fn apply(&self, value: &RawValue, room: usize) -> Option<Formatted> {
        let mut out = Formatted::default();
        match *value {
            RawValue::Text(text) => match self.text_section() {
                Some(section) => section.write_text(text, &mut out),
                // "If the format does not include a text section, text entered
                // in a cell is not affected by the format code."
                None => out.push(text),
            },
            RawValue::Number(n) if !n.is_finite() => out.push(&n.to_string()),
            RawValue::Number(n) => {
                // "If the cell value does not meet any of the criteria, then
                // pound signs are displayed across the width of the cell."
                let (section, own_sign) = self.pick(n)?;
                let negative = n < 0.0 && !own_sign;
                // The standard has dates back to the year 1 (§18.17.4.1), so that -1 is
                // 1899-12-29 or 1903-12-31. Excel shows pound signs, and in the 1904
                // system the date of 1 with a minus. That keeps a time below zero
                // readable, which is what those numbers mostly are.
                if negative && self.day_0 == 0 && matches!(section.kind, Kind::Date(_)) {
                    return None;
                }
                let more_than_zero = section.write_number(n.abs(), room, self.day_0, &mut out)?;
                // -0.4 as `0` is 0, as measured in Excel for Mac.
                if negative && more_than_zero {
                    out.negate();
                }
            }
        }
        Some(out)
    }
}

/// How many characters of a number a cell shows in General, "up to 11 digits
/// (inc. decimal point)" (§18.8.30). In public files the columns that Excel
/// fitted to such numbers have the width of 11, not of all digits.
pub(crate) const GENERAL_CHARS: usize = 11;

/// `n` in General (§18.8.30) with at most `room` characters, not counting a
/// minus sign: as many digits as that takes, of the 15 that Excel keeps, with an
/// exponent if more of them show so. `None` if there is no room for one that is
/// not zero.
///
/// Declared, not measured in Excel: a number whose digits all have room has no
/// exponent, so 0.00001234 shows so. The standard has the exponent for what does
/// not fit, or shows fewer digits without it. A public list of 70 expected texts
/// for 11 characters agrees, with 0.000000001 beside 1E-10.
pub(crate) fn general(n: f64, room: usize) -> Option<String> {
    if !n.is_finite() {
        return Some(n.to_string());
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let n = n.abs();
    if n.fract() == 0.0 && n < 1e15 && n < 10_f64.powi(room as i32) {
        return Some(format!("{sign}{n}"));
    }
    // The number times ten to the `shift`, and how many of its digits show.
    let form = |shift: i32, places: usize| {
        let (ints, decimals) = decimal(n, shift, places);
        let decimals = decimals.trim_end_matches('0');
        let digits = format!("{ints}{decimals}").trim_matches('0').len();
        let ints = if ints.is_empty() { "0" } else { &ints };
        (if decimals.is_empty() { ints.to_string() } else { format!("{ints}.{decimals}") }, digits)
    };
    let mut power = power_of(n);
    let ints = power.max(0) as usize + 1;
    let mut best = (String::new(), 0);
    if ints <= room {
        best = form(0, room.saturating_sub(ints + 1));
    }
    if best.0.len() > room || best.1 < form(-power, 14).1 {
        let end = |power: i32| format!("E{}{:02}", if power < 0 { '-' } else { '+' }, power.abs());
        let (mut mantissa, digits) = form(-power, room.saturating_sub(end(power).len() + 2));
        if mantissa == "10" {
            power += 1;
            mantissa.pop();
        }
        let scientific = mantissa + &end(power);
        if scientific.len() <= room && (best.0.len() > room || digits > best.1) {
            best = (scientific, digits);
        }
    }
    (best.1 > 0 && best.0.len() <= room).then(|| format!("{sign}{}", best.0))
}

/// The power of ten of the first of the 15 digits that Excel keeps of `n`.
fn power_of(n: f64) -> i32 {
    format!("{n:.14e}").rsplit('e').next().and_then(|e| e.parse().ok()).unwrap_or(0)
}

/// Whether `word` (lower case) stands at the start of `chars`, in any case.
fn starts_with(chars: &[char], word: &str) -> bool {
    chars.len() >= word.len() && word.chars().zip(chars).all(|(w, c)| c.eq_ignore_ascii_case(&w))
}

/// `n` times ten to the `shift`, rounded to `places` decimals: the digits before
/// the point, none for zero, and the `places` ones after it. A half rounds away
/// from zero, on the 15 digits Excel keeps of a number, so that 1.005 is 1.01
/// although the nearest binary number is just below it.
fn decimal(n: f64, shift: i32, places: usize) -> (String, String) {
    let scientific = format!("{n:.14e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let mut digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    // How many digits stand before the point; below zero, zeros follow it first.
    let mut point = exponent.parse::<i32>().unwrap_or(0) + 1 + shift;
    let keep = point + places as i32;
    if keep < 0 {
        digits.clear();
    } else if let Some(&next) = digits.get(keep as usize) {
        digits.truncate(keep as usize);
        if next >= b'5' {
            let nines = digits.iter().rev().take_while(|d| **d == b'9').count();
            let kept = digits.len() - nines;
            digits.truncate(kept);
            match digits.last_mut() {
                Some(last) => *last += 1,
                None => {
                    digits.push(b'1');
                    point += 1;
                }
            }
        }
    }
    let at = |i: i32| usize::try_from(i).ok().and_then(|i| digits.get(i)).map_or('0', |d| *d as char);
    let ints: String = (0..point).map(at).collect();
    (ints.trim_start_matches('0').to_string(), (point..point + places as i32).map(at).collect())
}

impl Section {
    /// Read one section from `start`; the second value is where the next one
    /// starts, if a `;` ends this one.
    fn read(chars: &[char], start: usize) -> (Self, Option<usize>) {
        let mut section = Section::default();
        let mut i = start;
        let mut next = None;
        // The last date or time code and its place, and those that were in brackets.
        let mut last = (' ', 0);
        let mut elapsed = String::new();
        let mut long_date = false;
        while let Some(&c) = chars.get(i) {
            let rest = &chars[i..];
            // How many of `letters` stand next to each other from `from` on.
            let run = |from: usize, letters: &str| rest[from..].iter().take_while(|c| letters.contains(c.to_ascii_lowercase())).count();
            i += 1;
            let token = match c.to_ascii_lowercase() {
                ';' => {
                    next = Some(i);
                    break;
                }
                '"' => {
                    let n = rest[1..].iter().take_while(|c| **c != '"').count();
                    section.literal(&rest[1..=n]);
                    i += n + 1;
                    continue;
                }
                '\\' | '_' | '*' => {
                    let Some(&x) = rest.get(1) else { break };
                    i += 1;
                    match c {
                        '_' => Token::Pad(x),
                        '*' => {
                            // All but the last asterisk are ignored.
                            section.tokens.retain(|t| !matches!(t, Token::Fill(_)));
                            Token::Fill(x)
                        }
                        _ => {
                            section.literal(&[x]);
                            continue;
                        }
                    }
                }
                '[' => {
                    let Some(end) = rest.iter().position(|c| *c == ']') else {
                        section.literal(&[c]);
                        continue;
                    };
                    i += end;
                    let inner = rest[1..end].iter().collect::<String>().to_ascii_lowercase();
                    long_date |= matches!(&inner[..], "$-f800" | "$-x-sysdate");
                    let unit = match inner.chars().next() {
                        Some(unit @ ('h' | 'm' | 's')) if inner.trim_matches(unit).is_empty() => if unit == 'm' { 'M' } else { unit },
                        _ => {
                            section.bracket(&rest[1..end], &inner);
                            continue;
                        }
                    };
                    last = (unit, section.tokens.len());
                    elapsed.push(unit);
                    Token::Elapsed(unit, inner.len())
                }
                '@' => Token::Value,
                '0' | '#' | '?' => Token::Digit(c),
                '.' if last.0 == 's' && run(1, "0") > 0 => {
                    // Excel has three decimals of a second at most.
                    let places = run(1, "0").min(3);
                    section.kind = Kind::Date(places);
                    i += places;
                    Token::Decimals
                }
                '.' => Token::Point,
                ',' => Token::Comma,
                '%' => Token::Percent,
                '/' => {
                    let mut number = 0;
                    while let Some(digit) = chars.get(i).and_then(|c| c.to_digit(10)).filter(|digit| number + digit > 0 && number < MAX_FIXED / 10) {
                        number = number * 10 + digit;
                        i += 1;
                    }
                    Token::Slash(number)
                }
                'e' if matches!(rest.get(1), Some('+' | '-')) && section.has(Token::is_digit) => {
                    i += 1;
                    Token::Power(c, rest[1] == '+')
                }
                'g' if starts_with(rest, "general") => {
                    i += 6;
                    Token::General
                }
                'e' | 'g' => {
                    let n = run(0, "eg");
                    i += n - 1;
                    Token::Year(rest[..n].iter().collect())
                }
                'a' if starts_with(rest, "am/pm") => {
                    last.0 = ' ';
                    i += 4;
                    Token::HalfDay(["AM", "PM"])
                }
                'a' if starts_with(rest, "a/p") => {
                    last.0 = ' ';
                    i += 2;
                    Token::HalfDay(if c == 'a' { ["a", "p"] } else { ["A", "P"] })
                }
                mut unit @ ('y' | 'm' | 'd' | 'h' | 's') => {
                    let n = run(0, unit.encode_utf8(&mut [0; 4]));
                    i += n - 1;
                    // "If "m" or "mm" code is used immediately after the "h" or "hh" code
                    // (for hours) or immediately before the "ss" code (for seconds), the
                    // application shall display minutes instead of the month." Text may
                    // stand between, and right after a second it is minutes too.
                    if unit == 's' && last.0 == 'm' {
                        if let Token::Date(month, 1 | 2) = &mut section.tokens[last.1] {
                            *month = 'M';
                        }
                    } else if unit == 'm' && n < 3 && matches!(last.0, 'h' | 's') {
                        unit = 'M';
                    }
                    last = (unit, section.tokens.len());
                    // What is in brackets once counts on in the rest of the section.
                    if elapsed.contains(unit) { Token::Elapsed(unit, n) } else { Token::Date(unit, n) }
                }
                _ => {
                    section.literal(&[c]);
                    continue;
                }
            };
            section.tokens.push(token);
        }
        if long_date {
            section.tokens = Section::read(&LONG_DATE.chars().collect::<Vec<_>>(), 0).0.tokens;
        }
        if section.has(|t| matches!(t, Token::Date(..) | Token::Elapsed(..) | Token::HalfDay(_))) || matches!(&section.tokens[..], [Token::Year(year)] if year.contains(['e', 'E'])) {
            if matches!(section.kind, Kind::Plain) {
                section.kind = Kind::Date(0);
            }
        } else if section.tokens.is_empty() && i > start + usize::from(next.is_some()) {
            // A section of brackets alone (`[Red][<=100]`) shows the number. One
            // that is empty, or has an empty text (`""`), hides it.
            section.tokens = vec![Token::General];
        } else if section.has(Token::is_digit) {
            section.kind = Kind::Number(section.digits());
        }
        (section, next)
    }

    fn has(&self, test: fn(&Token) -> bool) -> bool {
        self.tokens.iter().any(test)
    }

    fn literal(&mut self, text: &[char]) {
        match self.tokens.last_mut() {
            Some(Token::Literal(last)) => last.extend(text),
            _ => self.tokens.push(Token::Literal(text.iter().collect())),
        }
    }

    /// What stands in square brackets, and that in lower case. One that is none of
    /// these is ignored.
    fn bracket(&mut self, inner: &[char], lower: &str) {
        const COLORS: [&str; 8] = ["black", "white", "red", "green", "blue", "yellow", "magenta", "cyan"];
        if let ['$', symbol @ ..] = inner {
            // `[$€-407]`: a currency sign and a language. The sign shows.
            if let Some(sign) = symbol.split(|c| *c == '-').next().filter(|s| !s.is_empty()) {
                self.literal(sign);
            }
        } else if let Some(condition) = Condition::parse(lower) {
            self.condition = Some(condition);
        } else if let Some(i) = COLORS.iter().position(|c| *c == lower) {
            self.color = Some(i as u8);
        } else if let Some(n) = lower.strip_prefix("color").and_then(|n| n.trim().parse::<u8>().ok()) {
            // [Color1] is the palette's entry 8.
            self.color = (1..=56).contains(&n).then_some(n + 7);
        }
    }

    /// Count the placeholders and take out the commas that are not shown:
    /// between placeholders they part the thousands, after the last one of the
    /// whole number or of the decimals each divides by a thousand.
    fn digits(&mut self) -> Digits {
        let is_digit = Token::is_digit;
        let is_slash = |t: &Token| matches!(t, Token::Slash(_));
        let tokens = &self.tokens;
        let place = |test: fn(&Token) -> bool| tokens.iter().position(test);
        let point = place(|t| matches!(t, Token::Point));
        let power = place(|t| matches!(t, Token::Power(..)));
        // "If this symbol is preceded and followed by a number symbol (0, #, and ?), it
        // is interpreted as the fraction format symbol". Two of them are a mask, as in
        // `00/00/0000`.
        let slash = place(is_slash).filter(|at| {
            let (before, after) = tokens.split_at(*at);
            let followed = matches!(after[0], Token::Slash(1..)) || after.iter().any(is_digit);
            before.iter().any(is_digit) && followed && point.or(power).is_none() && !after[1..].iter().any(is_slash)
        });
        let end = [point, power, slash].into_iter().flatten().min().unwrap_or(tokens.len());
        let last_int = tokens[..end].iter().rposition(is_digit);
        let last = tokens.iter().rposition(is_digit);
        let percents = tokens.iter().filter(|t| matches!(t, Token::Percent)).count();
        let top = tokens[..end].iter().rev().skip_while(|t| !is_digit(t)).take_while(|t| is_digit(t)).count();
        let mut digits = Digits { shift: 2 * percents as i32, top: if slash.is_some() { top } else { 0 }, ..Digits::default() };
        let mut i = 0;
        self.tokens.retain(|t| {
            let at = i;
            i += 1;
            match t {
                Token::Digit(_) if at < end => digits.ints += 1,
                Token::Digit(_) if slash.is_some() => {}
                Token::Digit(_) if power.is_some_and(|power| power < at) => digits.power += 1,
                Token::Digit(c) => {
                    digits.decimals += 1;
                    if *c == '0' {
                        digits.forced = digits.decimals;
                    }
                }
                Token::Comma if digits.ints + digits.decimals > 0 => {
                    if Some(at) < last_int {
                        digits.thousands = true;
                    } else if at < end || Some(at) > last {
                        digits.shift -= 3;
                    }
                    return false;
                }
                _ => {}
            }
            true
        });
        digits.ints -= digits.top;
        digits
    }

    /// Put the tokens out in order. `special` writes the one it is given if it depends
    /// on the value, and says how it shows.
    fn write(&self, out: &mut Formatted, special: &mut dyn FnMut(&Token, &mut String) -> Shown) {
        out.color = self.color;
        let mut written = 0;
        let mut s = String::new();
        for token in &self.tokens {
            // A code can ask for a long text a thousand times over, and a cell
            // holds no more than this of it.
            if written >= MAX_CELL_CHARS {
                break;
            }
            s.clear();
            match token {
                Token::Pad(c) => out.parts.push(Part::Pad(*c)),
                Token::Fill(c) => out.parts.push(Part::Fill(*c)),
                _ => {
                    let shown = special(token, &mut s);
                    if !matches!(shown, Shown::Written) {
                        token.typed(&mut s);
                    }
                    match shown {
                        Shown::Hidden => {}
                        Shown::Blank => s.chars().for_each(|_| out.push(" ")),
                        _ => out.push(&s),
                    }
                    written += s.chars().count();
                }
            }
        }
    }

    fn write_text(&self, text: &str, out: &mut Formatted) {
        self.write(out, &mut |token, s| {
            if !matches!(token, Token::Value | Token::General) {
                return Shown::Typed;
            }
            s.push_str(text);
            Shown::Written
        });
    }

    /// `n` is not negative. Whether what shows is more than zero, so that a minus
    /// sign says something.
    fn write_number(&self, n: f64, room: usize, day_0: u32, out: &mut Formatted) -> Option<bool> {
        match &self.kind {
            // A section with an `@` is for text. It is the only one here, so there is
            // none for a number, which shows as in General: 5 as `@" km"` is 5, as
            // measured in Excel for Mac.
            Kind::Plain if self.has(|t| matches!(t, Token::Value)) => {
                out.color = self.color;
                out.push(&general(n, room)?);
            }
            Kind::Plain => self.write_text(&general(n, room)?, out),
            Kind::Number(digits) if digits.top > 0 => return Some(self.write_fraction(n, digits, out)),
            Kind::Number(digits) => return Some(self.write_digits(n, digits, out)),
            Kind::Date(places) => self.write_date(n, *places, day_0, out)?,
        }
        Some(true)
    }

    fn write_digits(&self, n: f64, digits: &Digits, out: &mut Formatted) -> bool {
        let (power, (ints, decimals)) = match digits.power {
            0 => (0, decimal(n, digits.shift, digits.decimals)),
            _ => scientific(n, digits),
        };
        // Zeros at the end show up to the last `0` placeholder.
        let shown = decimals.trim_end_matches('0').len().max(digits.forced);
        let mut whole = Places::new(&ints, digits.ints);
        whole.thousands = digits.thousands;
        // With an exponent, zero has one at each placeholder before the point.
        whole.zeros = digits.power > 0 && n == 0.0;
        let exponent = power.abs().to_string();
        let mut exponent = Places::new(&exponent, digits.power);
        let mut sign = "";
        let mut seen_decimals = 0;
        let (mut after_point, mut after_power) = (false, false);
        self.write(out, &mut |token, s| {
            match token {
                Token::Digit(c) if after_power => {
                    s.push_str(std::mem::take(&mut sign));
                    exponent.put(*c, s);
                }
                Token::Digit(c) if !after_point => whole.put(*c, s),
                Token::Digit(c) => {
                    if seen_decimals < shown {
                        s.push_str(&decimals[seen_decimals..=seen_decimals]);
                    } else if *c == '?' {
                        s.push(' ');
                    }
                    seen_decimals += 1;
                }
                Token::Point if !after_point && !after_power => {
                    if digits.ints == 0 {
                        s.push_str(&ints);
                    }
                    s.push('.');
                    after_point = true;
                }
                Token::Power(e, plus) if digits.power > 0 && !after_power => {
                    // The sign stands at the first digit.
                    sign = if power < 0 { "-" } else if *plus { "+" } else { "" };
                    s.push(*e);
                    after_power = true;
                }
                _ => return Shown::Typed,
            }
            Shown::Written
        });
        !ints.is_empty() || decimals.bytes().any(|d| d != b'0')
    }

    /// Write `n` as a fraction. What shows of a part that is zero, and of the text
    /// between the parts, is as in the results that Excel stored.
    fn write_fraction(&self, n: f64, digits: &Digits, out: &mut Formatted) -> bool {
        let typed: Vec<char> = self.tokens.iter().filter_map(|t| if let Token::Digit(c) = t { Some(*c) } else { None }).collect();
        let (ints, rest) = typed.split_at(digits.ints);
        let (tops, bottoms) = rest.split_at(digits.top);
        let fixed = self.tokens.iter().find_map(|t| if let Token::Slash(d @ 1..) = t { Some(*d) } else { None });
        let (whole, top, bottom) = fraction(n * 10_f64.powi(digits.shift), fixed, bottoms.len());
        let mixed = !ints.is_empty();
        let (whole, top) = if mixed { (whole, top) } else { (0.0, whole * bottom + top) };
        // 3 as `# ?/?` has no fraction, and as `# 0/?` it has 0/1.
        let no_fraction = mixed && top == 0.0 && !tops.contains(&'0');
        // Then there is a whole number at least, if it is a zero.
        let zero = whole == 0.0 && top == 0.0 && (no_fraction || ints.contains(&'?'));
        let no_whole = mixed && whole == 0.0 && !zero && !ints.contains(&'0');
        let blank = |typed: &[char]| if typed.contains(&'?') { Shown::Blank } else { Shown::Hidden };
        let text = |n: f64| decimal(n, 0, 0).0;
        let (whole_text, mut top_text) = (if zero { "0".to_string() } else { text(whole) }, text(top));
        if top_text.is_empty() {
            top_text.push('0');
        }
        let mut whole_places = Places::new(&whole_text, ints.len());
        whole_places.thousands = digits.thousands;
        let mut top_places = Places::new(&top_text, tops.len());
        // Zeros fill the number below on its left, and spaces on its right.
        let zeros = bottoms.iter().position(|c| *c == '0').map_or(0, |at| bottoms.len() - at);
        let spaces = if bottoms.contains(&'?') { bottoms.len() } else { 0 };
        let mut bottom_text = format!("{:<spaces$}", format!("{bottom:0zeros$}"));
        let mut seen = 0;
        let mut done = false;
        self.write(out, &mut |token, s| {
            let at = seen;
            let in_fraction = mixed && at >= ints.len() && !done;
            match token {
                Token::Digit(_) => seen += 1,
                Token::Slash(_) => done |= fixed.is_some(),
                _ if in_fraction && at == ints.len() && no_whole => return blank(&typed[..at + tops.len()]),
                _ => {}
            }
            done |= fixed.is_none() && seen == typed.len();
            match token {
                _ if in_fraction && no_fraction => return blank(&typed),
                Token::Digit(c) if at < ints.len() => whole_places.put(*c, s),
                Token::Digit(c) if at < ints.len() + tops.len() => top_places.put(*c, s),
                Token::Digit(_) if fixed.is_none() => s.push_str(&std::mem::take(&mut bottom_text)),
                _ => return Shown::Typed,
            }
            Shown::Written
        });
        whole + top > 0.0
    }

    /// Write a date, a time of day or an elapsed time. "Cells formatted with a date or
    /// time format and which contain date or time values which do not meet the
    /// requirements specified shall show the pound sign ("#") across the width of the
    /// cell" (§18.8.31): `None`.
    ///
    /// The value is rounded to the last decimal of a second that shows, or to a whole
    /// second, and what follows is cut off: a second before midnight is `23:59`.
    /// Declared: that second is also rounded where only the day shows, so that it is
    /// always the day that would stand beside the time.
    fn write_date(&self, n: f64, places: usize, day_0: u32, out: &mut Formatted) -> Option<()> {
        let parts = 10_u64.pow(places as u32);
        // Too large a number becomes the largest there is.
        let rounded = (n * (86_400 * parts) as f64).round() as u64;
        let (seconds, part) = (rounded / parts, rounded % parts);
        let day = day_of((seconds / 86_400) as f64, day_0)?;
        let (year, month, date) = date_of(day);
        let (year, month_name) = (u64::from(year), MONTHS[month as usize - 1]);
        let (month, date) = (u64::from(month), u64::from(date));
        let weekday = WEEKDAYS[weekday_of(day)];
        let half_day = self.has(|t| matches!(t, Token::HalfDay(_)));
        self.write(out, &mut |token, s| {
            let count = |unit: &char| seconds / if *unit == 'h' { 3600 } else if *unit == 'M' { 60 } else { 1 };
            let (n, len) = match token {
                Token::Date('m', len @ 3..) => {
                    s.push_str(if *len == 3 { &month_name[..3] } else if *len == 5 { &month_name[..1] } else { month_name });
                    return Shown::Written;
                }
                Token::Date('d', len @ 3..) => {
                    s.push_str(if *len == 3 { &weekday[..3] } else { weekday });
                    return Shown::Written;
                }
                Token::HalfDay(names) => {
                    s.push_str(names[usize::from(count(&'h') % 24 >= 12)]);
                    return Shown::Written;
                }
                // Outside Japan and Taiwan `e` "becomes "yyyy"" and `ee` "becomes "yy"".
                Token::Year(typed) => match typed.matches(['e', 'E']).count() {
                    0 => return Shown::Hidden,
                    2 => (year % 100, 2),
                    _ => (year, 4),
                },
                Token::Date('y', 1 | 2) => (year % 100, 2),
                Token::Date('y', _) => (year, 4),
                Token::Date('m', len) => (month, *len),
                Token::Date('d', len) => (date, *len),
                Token::Date('h', len) if half_day => ((count(&'h') + 11) % 12 + 1, 2.min(*len)),
                Token::Date(unit, len) => (count(unit) % if *unit == 'h' { 24 } else { 60 }, 2.min(*len)),
                Token::Elapsed(unit, len) => (count(unit), 2.min(*len)),
                Token::Decimals => {
                    s.push('.');
                    (part, places)
                }
                _ => return Shown::Typed,
            };
            *s += &format!("{n:0len$}");
            Shown::Written
        });
        Some(())
    }
}

impl Token {
    fn is_digit(&self) -> bool {
        matches!(self, Token::Digit(_))
    }

    /// Put it out as it is typed.
    fn typed(&self, s: &mut String) {
        match self {
            Token::Literal(text) | Token::Year(text) => s.push_str(text),
            Token::Digit(c) => s.push(*c),
            Token::Point => s.push('.'),
            Token::Comma => s.push(','),
            Token::Percent => s.push('%'),
            Token::Power(e, plus) => s.extend([*e, if *plus { '+' } else { '-' }]),
            Token::Slash(0) => s.push('/'),
            Token::Slash(n) => *s = format!("/{n}"),
            Token::Date(c, n) => s.extend(std::iter::repeat_n(c.to_ascii_lowercase(), *n)),
            _ => {}
        }
    }
}

/// The digits of a whole number on their way to their placeholders.
struct Places<'a> {
    digits: &'a str,
    /// How many placeholders are left.
    left: usize,
    begun: bool,
    thousands: bool,
    /// Zeros show from here on.
    zeros: bool,
}

impl<'a> Places<'a> {
    fn new(digits: &'a str, left: usize) -> Self {
        Places { digits, left, begun: false, thousands: false, zeros: false }
    }

    /// Write what shows at the next placeholder, which is a `c`. The first also takes
    /// the digits there is no placeholder for.
    fn put(&mut self, c: char, s: &mut String) {
        self.left = self.left.saturating_sub(1);
        let len = self.digits.len();
        let from = if self.begun { self.left } else { self.left.max(len.saturating_sub(1)) };
        self.begun = true;
        self.zeros |= c == '0';
        for place in (self.left..=from).rev() {
            let blank = place >= len && !self.zeros;
            if blank && c == '#' {
                continue;
            }
            let digit = len.checked_sub(place + 1).map_or("0", |i| &self.digits[i..=i]);
            s.push_str(if blank { " " } else { digit });
            if self.thousands && place > 0 && place % 3 == 0 {
                s.push(if blank { ' ' } else { ',' });
            }
        }
    }
}

/// `n` with an exponent: that, and the digits before and after the point. The
/// exponent is a multiple of the placeholders before the point, so that `##0.0E+0`
/// has 12.2E+6.
fn scientific(n: f64, digits: &Digits) -> (i32, (String, String)) {
    let step = digits.ints.max(1) as i32;
    let mut power = if n == 0.0 { 0 } else { power_of(n).div_euclid(step) * step + i32::from(digits.ints == 0) };
    loop {
        let parts = decimal(n, -power, digits.decimals);
        if parts.0.len() <= digits.ints {
            return (power, parts);
        }
        // 9.99 has become 10.0.
        power += step;
    }
}

/// The most digits that the lower number of a fraction is looked for in, more than a
/// number has beside its whole part.
const MAX_PLACES: usize = 7;

/// The lower number of `# ?/8` is less than this.
const MAX_FIXED: u32 = 10_000_000;

/// `n` as a whole number and a fraction: over `fixed`, or over a number of up to
/// `places` digits. That one is the last of the convergents of the continued
/// fraction with so few digits, not the nearest of all: 0.456 is 1/2 with one digit,
/// not 4/9. Declared, not measured in Excel for the numbers where it matters.
fn fraction(n: f64, fixed: Option<u32>, places: usize) -> (f64, f64, f64) {
    let whole = n.trunc();
    let part = n - whole;
    let (mut top, mut bottom) = (0.0, 1.0);
    if let Some(fixed) = fixed {
        bottom = f64::from(fixed);
        top = (part * bottom).round();
    } else {
        let most = 10_f64.powi(places.min(MAX_PLACES) as i32);
        let (mut top_before, mut bottom_before) = (1.0, 0.0);
        let mut rest = part;
        while rest > 0.0 {
            let turned = 1.0 / rest;
            let times = turned.floor();
            let next = times * bottom + bottom_before;
            if next >= most {
                break;
            }
            (top_before, top) = (top, times * top + top_before);
            (bottom_before, bottom) = (bottom, next);
            rest = turned - times;
        }
    }
    if top < bottom { (whole, top, bottom) } else { (whole + 1.0, 0.0, bottom) }
}

/// The first day of a date system in the 1900 one, the 1904 system if `date1904`.
pub(crate) fn day_0(date1904: bool) -> u32 {
    if date1904 { DAY_0_OF_1904 } else { 0 }
}

/// The day of a serial number, in the 1900 system, where `day_0` is the first day of its own.
/// `None` if it has none.
pub(crate) fn day_of(serial: f64, day_0: u32) -> Option<u32> {
    let day = Some(serial).filter(|serial| (0.0..f64::from(END_OF_DATES)).contains(serial))? as u32 + day_0;
    Some(day).filter(|day| *day < END_OF_DATES)
}

/// How many days after a Sunday a day is. Day 1 is a Sunday, and with the 29 February 1900 that
/// never was the days of the week are right from the next day on.
pub(crate) fn weekday_of(day: u32) -> usize {
    (day as usize + 6) % 7
}

/// Year, month and day of a day in the 1900 system, which has a 29 February 1900
/// and a day 0, as Excel has. The standard's day 0 is 30 December 1899
/// (§18.17.4.1), so that all days up to that February have other dates there, but the
/// sheets were made with these.
pub(crate) fn date_of(day: u32) -> (u32, u32, u32) {
    match day {
        0 => return (1900, 1, 0),
        60 => return (1900, 2, 29),
        _ => {}
    }
    // Days since 1 March of the year 0: with it a year ends in its leap day.
    let days = day + 693_900 - u32::from(day > 60);
    let (centuries, days) = (days / 146_097, days % 146_097);
    let year = (days - days / 1460 + days / 36_524 - days / 146_096) / 365;
    let days = days - (365 * year + year / 4 - year / 100);
    let month = (5 * days + 2) / 153;
    (400 * centuries + year + u32::from(month > 9), (month + 2) % 12 + 1, days - (153 * month + 2) / 5 + 1)
}

/// The day of a date of the year 1900 or later, the other way round than [`date_of`]. A day that its
/// month does not have is in the next one.
pub(crate) fn day_at(year: u32, month: u32, day: u32) -> u32 {
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    let day = days - 693_900;
    day + u32::from(day >= 60)
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

const WEEKDAYS: [&str; 7] = [
    "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
];

#[cfg(test)]
mod tests;
