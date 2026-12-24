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
//! `General`, and the date and time codes `y m d h s AM/PM`.
//!
//! Declared, not read yet:
//!  - Fractions (`# ?/?`) and exponents (`0.00E+00`). The number shows as in
//!    General, which has its value right.
//!  - Elapsed time (`[h]`) shows the time of day in its brackets, `mmmmm` is the
//!    whole month and `A/P` is `AM` or `PM`. A `m` counts as minutes right after
//!    the hour or right before the second, with no character between.
//!  - The 1904 date system. A date before the first day has no text. Declared,
//!    not measured in Excel: the standard lets dates run back to the year 1.

use std::borrow::Cow;

use ooxml_sml::workbook::{builtin_format_code, excel_date_to_ymd, excel_datetime_to_ymdhms};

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
    // The codes Excel takes from the system's region, in their en-US shape.
    // Declared, not measured: the standard writes 14 to 17 and 22 otherwise,
    // and does not list 5 to 8 and 41 to 44 at all. It ends 37 and 38 with a
    // space and 39 and 40 without one; they stay as it has them.
    let us = match num_fmt_id {
        5 => r##""$"#,##0_);\("$"#,##0\)"##,
        6 => r##""$"#,##0_);[Red]\("$"#,##0\)"##,
        7 => r##""$"#,##0.00_);\("$"#,##0.00\)"##,
        8 => r##""$"#,##0.00_);[Red]\("$"#,##0.00\)"##,
        14 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        22 => "m/d/yyyy h:mm",
        41 => r##"_(* #,##0_);_(* \(#,##0\);_(* "-"_);_(@_)"##,
        42 => r##"_("$"* #,##0_);_("$"* \(#,##0\);_("$"* "-"_);_(@_)"##,
        43 => r##"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"##,
        44 => r##"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"##,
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
pub(crate) fn formatted(value: &RawValue, format: Option<&NumberFormat>, room: usize) -> Option<Formatted<'static>> {
    match (format, value) {
        (Some(format), _) => format.apply(value, room),
        (None, RawValue::Number(n)) => Some(Formatted::plain(general(*n, room)?.into())),
        (None, RawValue::Text(text)) => Some(Formatted::plain(text.to_string().into())),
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

/// [`text_of`] for one value and a code.
pub(crate) fn format_value(value: &RawValue, code: &str) -> String {
    text_of(value, &NumberFormat::parse(code))
}

/// A value as its format shows it, left to right.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Formatted<'a> {
    pub(crate) parts: Vec<Part<'a>>,
    /// The section's colour as a place in the palette of §18.8.27: 0 to 7 for a
    /// name (`[Red]`), 8 to 63 for a number (`[Color3]`).
    pub(crate) color: Option<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Part<'a> {
    Text(Cow<'a, str>),
    /// `_x`: a space as wide as the character.
    Pad(char),
    /// `*x`: the character as often as it fits between what is left and right
    /// of it. There is one at most.
    Fill(char),
}

impl<'a> Formatted<'a> {
    pub(crate) fn plain(text: Cow<'a, str>) -> Self {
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
    pub(crate) fn with_pads(&self, shown: impl Fn(char) -> char) -> Cow<'_, str> {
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
            Some(Part::Text(last)) => last.to_mut().push_str(s),
            _ if s.is_empty() => {}
            _ => self.parts.push(Part::Text(s.to_string().into())),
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
    Date,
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
    /// The power of ten the number is multiplied by: 2 for `%`, less 3 for
    /// every scaling comma.
    shift: i32,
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
    /// A run of one of `y m d h s`, and its length.
    Date(char, usize),
    AmPm,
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

/// The day after the last one, 9999-12-31 (§18.17.4.1).
const END_OF_DATES: f64 = 2_958_466.0;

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
        NumberFormat { code: code.to_string(), sections, has_parts }
    }

    pub(crate) fn code(&self) -> &str {
        &self.code
    }

    /// The section for text: the fourth, or else a last one that has an `@`.
    fn text_section(&self) -> Option<&Section> {
        let last = self.sections.last()?;
        (self.sections.len() == 4 || last.tokens.contains(&Token::Value)).then_some(last)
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
        self.pick(n).is_some_and(|(section, _)| section.tokens.contains(&Token::General))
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
                Some(c) => c.holds(n).then_some((section, c.only_negative())),
                None => Some((section, i == 1 && sections[0].condition.is_none())),
            }
        })
    }

    /// A number in General has at most `room` characters ([`general`]). `None`
    /// is for one that the format has no text for, which shows as pound signs
    /// across the width of the cell.
    pub(crate) fn apply(&self, value: &RawValue, room: usize) -> Option<Formatted<'static>> {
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
                if n < 0.0 && !own_sign {
                    if section.kind == Kind::Date {
                        return None;
                    }
                    out.push("-");
                }
                section.write_number(n.abs(), room, &mut out)?;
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
    let mut power = format!("{n:.14e}").rsplit('e').next().and_then(|e| e.parse::<i32>().ok()).unwrap_or(0);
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
        let mut unread = false;
        while let Some(&c) = chars.get(i) {
            let rest = &chars[i..];
            i += 1;
            match c.to_ascii_lowercase() {
                ';' => {
                    next = Some(i);
                    break;
                }
                '"' => {
                    let text = rest[1..].iter().take_while(|c| **c != '"');
                    let text: String = text.collect();
                    i += text.chars().count() + 1;
                    section.literal(&text);
                }
                '\\' | '_' | '*' => {
                    let Some(&x) = rest.get(1) else { break };
                    i += 1;
                    match c {
                        '\\' => section.literal(x.encode_utf8(&mut [0; 4])),
                        '_' => section.tokens.push(Token::Pad(x)),
                        _ => {
                            // All but the last asterisk are ignored.
                            section.tokens.retain(|t| !matches!(t, Token::Fill(_)));
                            section.tokens.push(Token::Fill(x));
                        }
                    }
                }
                '[' => match rest.iter().position(|c| *c == ']') {
                    Some(end) => {
                        section.bracket(&rest[1..end].iter().collect::<String>());
                        i += end;
                    }
                    None => section.literal("["),
                },
                '@' => section.tokens.push(Token::Value),
                '0' | '#' | '?' => section.tokens.push(Token::Digit(c)),
                '.' => section.tokens.push(Token::Point),
                ',' => section.tokens.push(Token::Comma),
                '%' => section.tokens.push(Token::Percent),
                'g' if starts_with(rest, "general") => {
                    section.tokens.push(Token::General);
                    i += 6;
                }
                'a' if starts_with(rest, "am/pm") => {
                    section.tokens.push(Token::AmPm);
                    i += 4;
                }
                'a' if starts_with(rest, "a/p") => {
                    section.tokens.push(Token::AmPm);
                    i += 2;
                }
                date @ ('y' | 'm' | 'd' | 'h' | 's') => {
                    let n = rest.iter().take_while(|c| c.eq_ignore_ascii_case(&date)).count();
                    section.tokens.push(Token::Date(date, n));
                    i += n - 1;
                }
                lower => {
                    let after = rest.get(1).copied().unwrap_or(' ');
                    unread |= match lower {
                        'e' => matches!(after, '+' | '-'),
                        '/' => {
                            matches!(section.tokens.last(), Some(Token::Digit(_)))
                                && matches!(after, '0'..='9' | '#' | '?')
                        }
                        _ => false,
                    };
                    section.literal(c.encode_utf8(&mut [0; 4]));
                }
            }
        }
        let has = |test: fn(&Token) -> bool| section.tokens.iter().any(test);
        if has(|t| matches!(t, Token::Date(..) | Token::AmPm)) {
            section.kind = Kind::Date;
        } else if unread || (section.tokens.is_empty() && i > start + usize::from(next.is_some())) {
            // A section of brackets alone (`[Red][<=100]`) shows the number. One
            // that is empty, or has an empty text (`""`), hides it.
            section.tokens = vec![Token::General];
        } else if has(|t| matches!(t, Token::Digit(_))) {
            section.kind = Kind::Number(section.digits());
        }
        (section, next)
    }

    fn literal(&mut self, s: &str) {
        match self.tokens.last_mut() {
            Some(Token::Literal(last)) => last.push_str(s),
            _ => self.tokens.push(Token::Literal(s.to_string())),
        }
    }

    /// What stands in square brackets. One that is none of these is ignored.
    fn bracket(&mut self, inner: &str) {
        const COLORS: [&str; 8] = ["black", "white", "red", "green", "blue", "yellow", "magenta", "cyan"];
        let lower = inner.to_ascii_lowercase();
        if let Some(symbol) = inner.strip_prefix('$') {
            // `[$€-407]`: a currency sign and a language. The sign shows.
            if let Some(sign) = symbol.split('-').next().filter(|s| !s.is_empty()) {
                self.literal(sign);
            }
        } else if let Some(condition) = Condition::parse(inner) {
            self.condition = Some(condition);
        } else if let Some(i) = COLORS.iter().position(|c| *c == lower) {
            self.color = Some(i as u8);
        } else if let Some(n) = lower.strip_prefix("color").and_then(|n| n.trim().parse::<u8>().ok()) {
            // [Color1] is the palette's entry 8.
            self.color = (1..=56).contains(&n).then_some(n + 7);
        } else if let Some(unit) = lower.chars().next().filter(|c| "hms".contains(*c)) {
            if lower.chars().all(|c| c == unit) {
                self.literal("[");
                self.tokens.push(Token::Date(unit, lower.len()));
                self.literal("]");
            }
        }
    }

    /// Count the placeholders and take out the commas that are not shown:
    /// between placeholders they part the thousands, after the last one of the
    /// whole number or of the decimals each divides by a thousand.
    fn digits(&mut self) -> Digits {
        let is_digit = |t: &Token| matches!(t, Token::Digit(_));
        let point = self.tokens.iter().position(|t| *t == Token::Point).unwrap_or(self.tokens.len());
        let last_int = self.tokens[..point].iter().rposition(is_digit);
        let last = self.tokens.iter().rposition(is_digit);
        let mut digits = Digits::default();
        if self.tokens.contains(&Token::Percent) {
            digits.shift = 2;
        }
        let mut i = 0;
        self.tokens.retain(|t| {
            let at = i;
            i += 1;
            match t {
                Token::Digit(_) if at < point => digits.ints += 1,
                Token::Digit(c) => {
                    digits.decimals += 1;
                    if *c == '0' {
                        digits.forced = digits.decimals;
                    }
                }
                Token::Comma if digits.ints + digits.decimals > 0 => {
                    if Some(at) < last_int {
                        digits.thousands = true;
                    } else if at < point || Some(at) > last {
                        digits.shift -= 3;
                    }
                    return false;
                }
                _ => {}
            }
            true
        });
        digits
    }

    /// Put the tokens out in order. `special` writes the one at an index if it
    /// depends on the value and says whether it did; the others show as typed.
    fn write(&self, out: &mut Formatted, special: &mut dyn FnMut(usize, &mut String) -> bool) {
        out.color = self.color;
        let mut written = 0;
        for (i, token) in self.tokens.iter().enumerate() {
            // A code can ask for a long text a thousand times over, and a cell
            // holds no more than this of it.
            if written >= MAX_CELL_CHARS {
                break;
            }
            let mut s = String::new();
            match token {
                Token::Literal(text) => out.push(text),
                Token::Pad(c) => out.parts.push(Part::Pad(*c)),
                Token::Fill(c) => out.parts.push(Part::Fill(*c)),
                _ => {
                    if !special(i, &mut s) {
                        match token {
                            Token::Digit(c) => s.push(*c),
                            Token::Point => s.push('.'),
                            Token::Comma => s.push(','),
                            Token::Percent => s.push('%'),
                            Token::Date(c, n) => s.extend(std::iter::repeat_n(*c, *n)),
                            _ => {}
                        }
                    }
                    out.push(&s);
                    written += s.chars().count();
                }
            }
        }
    }

    fn write_text(&self, text: &str, out: &mut Formatted) {
        self.write(out, &mut |i, s| {
            let shown = matches!(self.tokens[i], Token::Value | Token::General);
            if shown {
                s.push_str(text);
            }
            shown
        });
    }

    /// `n` is not negative; a sign is written before.
    fn write_number(&self, n: f64, room: usize, out: &mut Formatted) -> Option<()> {
        match &self.kind {
            Kind::Plain => self.write_text(&general(n, room)?, out),
            Kind::Number(digits) => self.write_digits(n, digits, out),
            // "Cells formatted with a date or time format and which contain date
            // or time values which do not meet the requirements specified shall
            // show the pound sign ("#") across the width of the cell" (§18.8.31).
            Kind::Date if n >= END_OF_DATES => return None,
            Kind::Date => self.write_date(n, out),
        }
        Some(())
    }

    fn write_digits(&self, n: f64, digits: &Digits, out: &mut Formatted) {
        let (ints, decimals) = decimal(n, digits.shift, digits.decimals);
        // Zeros at the end show up to the last `0` placeholder.
        let shown = decimals.trim_end_matches('0').len().max(digits.forced);
        let (mut seen_ints, mut seen_decimals) = (0, 0);
        let mut after_point = false;
        let mut zeros = false;
        self.write(out, &mut |i, s| {
            match &self.tokens[i] {
                Token::Digit(c) if !after_point => {
                    // The first placeholder also takes the digits there is no
                    // placeholder for.
                    let place = digits.ints - 1 - seen_ints;
                    let from = if seen_ints == 0 { place.max(ints.len().saturating_sub(1)) } else { place };
                    seen_ints += 1;
                    zeros |= *c == '0';
                    for place in (place..=from).rev() {
                        let blank = place >= ints.len() && !zeros;
                        if blank && *c == '#' {
                            continue;
                        }
                        let digit = ints.len().checked_sub(place + 1).map_or("0", |i| &ints[i..=i]);
                        s.push_str(if blank { " " } else { digit });
                        if digits.thousands && place > 0 && place % 3 == 0 {
                            s.push(if blank { ' ' } else { ',' });
                        }
                    }
                }
                Token::Digit(c) => {
                    if seen_decimals < shown {
                        s.push_str(&decimals[seen_decimals..=seen_decimals]);
                    } else if *c == '?' {
                        s.push(' ');
                    }
                    seen_decimals += 1;
                }
                Token::Point if !after_point => {
                    if digits.ints == 0 {
                        s.push_str(&ints);
                    }
                    s.push('.');
                    after_point = true;
                }
                _ => return false,
            }
            true
        });
    }

    /// Write a date or a time of day. The days come from the parser, with the
    /// 1900 system's 29 February 1900.
    fn write_date(&self, serial: f64, out: &mut Formatted) {
        // The parser has no date for a serial below 1. Such a value is a time
        // of day, whose codes name no date.
        let (y, mo, d) = excel_date_to_ymd(serial).unwrap_or((1900, 1, 1));
        let (h, min, sec) = match excel_datetime_to_ymdhms(serial) {
            Some((_, _, _, h, m, s)) => (h, m, s),
            None => time_from_fraction(serial),
        };
        let half_day = self.tokens.contains(&Token::AmPm);
        let mut after_hour = false;
        self.write(out, &mut |i, s| {
            let before_second = matches!(self.tokens.get(i + 1), Some(Token::Date('s', _)));
            let two = |v: u32, n: usize| if n >= 2 { format!("{v:02}") } else { v.to_string() };
            let shown = match self.tokens[i] {
                Token::Date('y', n) if n >= 4 => format!("{y:04}"),
                Token::Date('y', _) => format!("{:02}", y % 100),
                Token::Date('d', 3) => WEEKDAYS[weekday_index(y, mo, d)][..3].to_string(),
                Token::Date('d', n) if n > 3 => WEEKDAYS[weekday_index(y, mo, d)].to_string(),
                Token::Date('d', n) => two(d, n),
                Token::Date('h', n) if half_day => two((h + 11) % 12 + 1, n),
                Token::Date('h', n) => two(h, n),
                Token::Date('s', n) => two(sec, n),
                Token::Date(_, n) if after_hour || before_second => two(min, n),
                Token::Date(_, n) if n < 3 => two(mo, n),
                Token::Date(_, n) => {
                    let month = MONTHS.get((mo as usize).wrapping_sub(1)).copied().unwrap_or("");
                    if n == 3 { month.get(..3).unwrap_or("").to_string() } else { month.to_string() }
                }
                Token::AmPm => (if h < 12 { "AM" } else { "PM" }).to_string(),
                _ => return false,
            };
            after_hour = matches!(self.tokens[i], Token::Date('h', _));
            s.push_str(&shown);
            true
        });
    }
}

/// Extract (hour24, minute, second) from a serial's fractional day, for
/// time-only values (serial < 1) the fork's datetime helper rejects. Mirrors
/// `excel_datetime_to_ymdhms`'s arithmetic (round the day-fraction to whole
/// seconds).
fn time_from_fraction(serial: f64) -> (u32, u32, u32) {
    let frac = serial.fract().abs();
    let total = (frac * 86400.0).round() as u32 % 86400;
    (total / 3600, (total % 3600) / 60, total % 60)
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

const WEEKDAYS: [&str; 7] = [
    "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
];

/// Zeller-style weekday index (0 = Sunday) for a proleptic Gregorian date.
fn weekday_index(y: i32, m: u32, d: u32) -> usize {
    let (y, m) = if m < 3 { (y - 1, m + 12) } else { (y, m) };
    let k = y % 100;
    let j = y / 100;
    // Zeller's congruence (Gregorian): 0 = Saturday, 1 = Sunday, …
    let h = (d as i32 + (13 * (m as i32 + 1)) / 5 + k + k / 4 + j / 4 + 5 * j) % 7;
    ((h + 6) % 7) as usize
}
