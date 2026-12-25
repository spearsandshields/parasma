//! The rules of a sheet that give cells a look by what they hold (§18.3.1.18): how they are
//! read, which of them are for a cell, and which of those are met.
//!
//! What a rule asks is known here where it compares a cell with constants. One that asks
//! anything else, or stands only in the part of the file that Excel 2010 added, is not
//! known: whether it is met cannot be said. The cell then shows nothing of what weaker rules
//! say of the same parts of its look, as that could be the wrong thing, and no weaker rule at
//! all if the rule has a `stopIfTrue`. In a cell whose value is not known none of them is.
//!
//! Colour scales, data bars and icon sets are left out altogether. They have no differential
//! format, so there is no part of a look that they could keep others from, and Excel gives
//! them no `stopIfTrue`.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::iter::Peekable;
use std::rc::Rc;

use ooxml_sml::types::{DifferentialFormat, Stylesheet};

use crate::engine::raw_xml::decode_char_refs;
use crate::engine::typed_xml::{read_element, xml_reader};

use super::format::{CellFormats, NumberFormats};
use super::grid::col_letters;
use super::index::{attr_bool_on, attr_val, next_tag, tag_name, SheetIndex};
use super::look::Dxf;
use super::merges::{parse_merge_ref, MergeRegion};
use super::model::{CellValue, ColorCtx};

/// The most rules of a sheet that are read, the most areas, and the most pairs of the two.
/// Declared: the later rules and areas show nothing, and nor do the weaker rules in theirs.
const MOST_RULES: usize = 16_384;
const MOST_AREAS: usize = 65_536;

/// The most rules that one cell is asked for, the strongest ones. Declared: the others show
/// nothing in it.
const MOST_ASKED: usize = 100;

/// How many steps may go into finding the rules that are for the cells of one page, and how
/// many into reading through the texts in them, each about a tenth of a second. Declared:
/// past the first the cells further down show no rules, and past the second none that has to
/// read through a text.
const MOST_STEPS: usize = 1 << 22;
const MOST_LETTERS: usize = 1 << 25;

/// What a rule asks of a cell.
#[derive(Debug, PartialEq)]
enum Asks {
    /// Whether it is less than a constant, equal to it, or greater.
    Compared([bool; 3], CellValue),
    /// Whether it lies between two constants. Either of them can be the greater one, as
    /// measured in Excel for Mac.
    Between(CellValue, CellValue),
    /// Whether it has a text in it somewhere.
    Contains(Vec<Glob>),
    /// Whether it begins with a text, or ends with one.
    Begins(String),
    Ends(String),
    /// Whether it holds nothing but spaces, if anything.
    Blank,
    Error,
}

/// Part of a text that is looked for: "question mark matches any single character; an
/// asterisk matches any sequence of characters" (§18.17.7.285, `SEARCH`).
#[derive(Debug, PartialEq)]
enum Glob {
    Any,
    One,
    /// Folded ([`folded`]).
    Is(char),
}

#[derive(Debug, PartialEq)]
struct Rule {
    /// `None` if it is not known.
    asks: Option<Asks>,
    /// Whether the rule is met where the answer is no.
    not: bool,
    /// "No rules with lower priority shall be applied over this rule, when this rule
    /// evaluates to true" (§18.3.1.10 `@stopIfTrue`).
    stops: bool,
    dxf: Rc<Dxf>,
}

/// The rules of a sheet.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Rules {
    /// The strongest first.
    list: Vec<Rule>,
    /// Which cells each is for, by its place in `list`.
    areas: Vec<(MergeRegion, u16)>,
}

impl Rules {
    /// The format of the rule at a place, and whether the rule is known.
    pub(super) fn format(&self, place: u16) -> (&Dxf, bool) {
        let rule = &self.list[usize::from(place)];
        (&rule.dxf, rule.asks.is_some())
    }

    /// The rules for one cell of the sheet, the strongest first.
    fn over(&self, row: u32, col: u32) -> Vec<u16> {
        let mut over: Vec<_> = self.areas.iter().filter(|(area, _)| area.contains(row, col)).map(|(_, place)| *place).collect();
        over.sort_unstable();
        over.dedup();
        over.truncate(MOST_ASKED);
        over
    }

    /// Those of the rules `asked` that have a say in the look of a cell with `value`: they
    /// are met, or not known and stronger than one that is met. `letters` is how many are
    /// left of [`MOST_LETTERS`].
    pub(super) fn shown(&self, asked: &[u16], value: &CellValue, letters: &Cell<usize>) -> Vec<u16> {
        let (mut shown, mut met) = (Vec::new(), 0);
        if *value == CellValue::Unknown {
            return shown;
        }
        for &place in asked {
            let rule = &self.list[usize::from(place)];
            if rule.asks.as_ref().is_some_and(|asks| asks.holds(value, letters).is_none_or(|holds| holds == rule.not)) {
                continue;
            }
            shown.push(place);
            if rule.asks.is_some() {
                met = shown.len();
            }
            if rule.stops {
                break;
            }
        }
        shown.truncate(met);
        shown
    }

    /// [`Self::shown`] for the cell in a row and a column of the sheet, if it holds `value`.
    pub(super) fn shown_at(&self, (row, col): (u32, u32), value: &CellValue) -> Vec<u16> {
        self.shown(&self.over(row, col), value, &Cell::new(MOST_LETTERS))
    }

    /// For the rows and columns of a page, given by the first and the last.
    pub(super) fn walk(&self, rows: (u32, u32), cols: (u32, u32)) -> RuleWalk<'_> {
        let mut below: Vec<_> = self.areas.iter().filter(|(area, _)| area.meets(rows, cols)).copied().collect();
        below.sort_by_key(|(area, _)| area.min_row);
        let none = Stretch { last: cols.1, asked: Vec::new(), on_empty: Vec::new() };
        RuleWalk {
            rules: self,
            cols,
            below: below.into_iter().peekable(),
            open: Vec::new(),
            stretches: vec![none],
            steps: MOST_STEPS,
            letters: Cell::new(MOST_LETTERS),
        }
    }
}

/// For one row of a page after the other from the top, the rules for its cells.
pub(super) struct RuleWalk<'a> {
    rules: &'a Rules,
    cols: (u32, u32),
    /// The areas that begin further down.
    below: Peekable<std::vec::IntoIter<(MergeRegion, u16)>>,
    /// Those over the row.
    open: Vec<(MergeRegion, u16)>,
    /// The columns of the page, from left to right.
    stretches: Vec<Stretch>,
    /// What is left of [`MOST_STEPS`] and of [`MOST_LETTERS`].
    steps: usize,
    letters: Cell<usize>,
}

/// Cells next to each other in a row that the same rules are for.
struct Stretch {
    /// Their last column.
    last: u32,
    asked: Vec<u16>,
    /// Those that show in an empty cell ([`Rules::shown`]).
    on_empty: Vec<u16>,
}

impl RuleWalk<'_> {
    pub(super) fn go_to(&mut self, row: u32) {
        let before = self.open.len();
        self.open.retain(|(area, _)| area.max_row >= row);
        let mut same = self.open.len() == before;
        while let Some(area) = self.below.next_if(|(area, _)| area.min_row <= row) {
            self.open.push(area);
            same = false;
        }
        if same {
            return;
        }
        // The columns where an area begins or has ended, and how many areas of each rule
        // there are from there on.
        let mut ends = Vec::with_capacity(2 * self.open.len() + 1);
        for (area, place) in &self.open {
            ends.extend([(area.min_col.max(self.cols.0), 1, *place), (area.max_col + 1, -1, *place)]);
        }
        ends.sort_unstable();
        ends.push((u32::MAX, 0, 0));
        self.stretches.clear();
        let (mut over, mut col) = (BTreeMap::new(), self.cols.0);
        for (next, more, place) in ends {
            if col < next && col <= self.cols.1 {
                let asked: Vec<u16> = over.keys().copied().take(MOST_ASKED).collect();
                let on_empty = self.rules.shown(&asked, &CellValue::Empty, &self.letters);
                self.steps = self.steps.saturating_sub(asked.len());
                self.stretches.push(Stretch { last: (next - 1).min(self.cols.1), asked, on_empty });
                col = next;
            }
            let areas = over.entry(place).or_insert(0);
            *areas += more;
            if *areas == 0 {
                over.remove(&place);
            }
        }
        self.spend(2 * self.open.len());
    }

    /// Takes `steps` from those that are left. After the last one there are no more rules.
    fn spend(&mut self, steps: usize) {
        self.steps = self.steps.saturating_sub(steps);
        if self.steps == 0 {
            self.open.clear();
            self.below = Vec::new().into_iter().peekable();
            self.stretches = vec![Stretch { last: self.cols.1, asked: Vec::new(), on_empty: Vec::new() }];
        }
    }

    /// The rules that show in the cell of the row in a column of the page, if it holds
    /// `value`.
    pub(super) fn shown(&self, col: u32, value: &CellValue) -> Vec<u16> {
        let stretch = &self.stretches[self.stretches.partition_point(|stretch| stretch.last < col)];
        self.rules.shown(&stretch.asked, value, &self.letters)
    }

    /// Those that show in any cell of the sheet, if it holds `value`.
    pub(super) fn shown_at(&mut self, (row, col): (u32, u32), value: &CellValue) -> Vec<u16> {
        self.spend(self.rules.areas.len());
        let asked = if self.steps > 0 { self.rules.over(row, col) } else { Vec::new() };
        self.rules.shown(&asked, value, &self.letters)
    }

    /// Whether any show in an empty cell of the row.
    pub(super) fn show_on_empty(&self) -> bool {
        self.stretches.iter().any(|stretch| !stretch.on_empty.is_empty())
    }

    /// Those that show in the cell of the row in a column of the page if it is empty, and the
    /// last column up to which they are the same.
    pub(super) fn on_empty(&self, col: u32) -> (&[u16], u32) {
        let from = &self.stretches[self.stretches.partition_point(|stretch| stretch.last < col)..];
        let same = from.iter().take_while(|stretch| stretch.on_empty == from[0].on_empty);
        (&from[0].on_empty, same.last().map_or(col, |stretch| stretch.last))
    }
}

impl Asks {
    /// Whether a cell with `value` is as it asks. `None` if that is not so and its opposite
    /// is not either.
    ///
    /// All of it was measured in Excel for Mac: no comparison is true of an error, not even
    /// that it differs, but it does not contain a text and is not blank. Texts are the same
    /// whatever their case. A number is looked through as it reads in the formula bar.
    fn holds(&self, value: &CellValue, letters: &Cell<usize>) -> Option<bool> {
        let text = || (!matches!(value, CellValue::Error(_))).then(|| value.bar_text());
        Some(match self {
            Asks::Compared(accepted, constant) => accepted[(compare(value, constant)? as i8 + 1) as usize],
            Asks::Between(one, other) => {
                let (least, most) = if compare(one, other)?.is_gt() { (other, one) } else { (one, other) };
                compare(value, least)?.is_ge() && compare(value, most)?.is_le()
            }
            Asks::Contains(sought) => match text() {
                Some(text) => contains(&text, sought, letters)?,
                None => false,
            },
            Asks::Begins(start) => text().is_some_and(|text| begins(folded(&text), folded(start))),
            Asks::Ends(end) => text().is_some_and(|text| begins(folded(&text).rev(), folded(end).rev())),
            Asks::Blank => match value {
                CellValue::Text(text) if text.starts_with(' ') => {
                    letters.set(letters.take().checked_sub(text.len())?);
                    text.trim_start_matches(' ').is_empty()
                }
                CellValue::Text(text) => text.is_empty(),
                value => matches!(value, CellValue::Empty),
            },
            Asks::Error => matches!(value, CellValue::Error(_)),
        })
    }
}

/// The characters of a text without their case.
fn folded(text: &str) -> impl DoubleEndedIterator<Item = char> + '_ {
    // One character for one, so it can go from the end as well.
    text.chars().map(|c| crate::fold_char(c).next().unwrap_or(c))
}

fn begins(mut text: impl Iterator<Item = char>, mut start: impl Iterator<Item = char>) -> bool {
    start.all(|c| text.next() == Some(c))
}

/// Whether what is `sought` is somewhere in `text`, `None` once no `letters` are left.
fn contains(text: &str, sought: &[Glob], letters: &Cell<usize>) -> Option<bool> {
    // Before the text is read, so that there is an end to it once they are used up.
    let mut left = letters.take().checked_sub(text.len())?;
    let text: Vec<char> = folded(text).collect();
    // Where in the text and in what is sought, and where the last `*` was. There could be
    // one before the first character.
    let (mut at, mut next, mut star) = (0, 0, (0, 0));
    let found = loop {
        left = left.checked_sub(1)?;
        match (sought.get(next), text.get(at)) {
            (None, _) => break true,
            (Some(Glob::Any), _) => {
                next += 1;
                star = (at, next);
            }
            (Some(Glob::One), Some(_)) => (at, next) = (at + 1, next + 1),
            (Some(Glob::Is(c)), Some(other)) if c == other => (at, next) = (at + 1, next + 1),
            // One character further on after the `*`.
            (Some(_), Some(_)) => {
                star.0 += 1;
                (at, next) = star;
            }
            (Some(_), None) => break false,
        }
    };
    letters.set(left);
    Some(found)
}

/// How a cell with `value` compares with a constant, `None` for an error.
///
/// Measured in Excel for Mac: a number is less than any text, and a text less than a truth
/// value. An empty cell is 0 beside a number, an empty text beside a text and FALSE beside a
/// truth value. Declared: texts go by their characters, not by the order of a language.
fn compare(value: &CellValue, constant: &CellValue) -> Option<Ordering> {
    use CellValue::{Bool, Empty, Error, Number, Text};
    let kind = |value: &CellValue| match value {
        Bool(_) => 2,
        Text(_) => 1,
        _ => 0,
    };
    match (value, constant) {
        (Error(_), _) => None,
        (Number(a), Number(b)) => compare_numbers(*a, *b),
        (Empty, Number(b)) => compare_numbers(0.0, *b),
        (Text(a), Text(b)) => Some(folded(a).cmp(folded(b))),
        (Empty, Text(b)) => Some("".cmp(b)),
        (Bool(a), Bool(b)) => Some(a.cmp(b)),
        (Empty, Bool(b)) => Some(false.cmp(b)),
        _ => Some(kind(value).cmp(&kind(constant))),
    }
}

/// By their first 15 digits, as many as Excel has: 1.1 - 1 is 0.1, as measured.
fn compare_numbers(a: f64, b: f64) -> Option<Ordering> {
    let near = a != b && (a - b).abs() <= a.abs().max(b.abs()) * 1e-13;
    let digits = |n: f64| if near { format!("{n:.14e}").parse().unwrap_or(n) } else { n };
    digits(a).partial_cmp(&digits(b))
}

/// The value of a `formula` that is a constant (§18.17.2.1).
fn constant(formula: &str) -> Option<CellValue> {
    let (rest, texts) = split_texts(formula)?;
    Some(match (rest.as_str(), &texts[..]) {
        ("\"", [text]) => CellValue::Text(text.as_str().into()),
        ("TRUE", _) => CellValue::Bool(true),
        ("FALSE", _) => CellValue::Bool(false),
        (number, _) if number.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '+' | '-')) => {
            CellValue::Number(number.parse().ok().filter(|n: &f64| n.is_finite())?)
        }
        _ => return None,
    })
}

/// A `formula` in upper case and without blanks, with a single quote in place of each text
/// in it, and those texts. `None` if one does not end, or is longer than the 255 characters
/// that Excel allows.
fn split_texts(formula: &str) -> Option<(String, Vec<String>)> {
    let (mut rest, mut texts) = (String::new(), Vec::new());
    let mut chars = formula.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut text = String::new();
            loop {
                match chars.next()? {
                    '"' if chars.next_if_eq(&'"').is_none() => break,
                    // Two quotes are one that is in the text.
                    c => text.push(c),
                }
            }
            texts.push(text);
        }
        rest.extend(c.to_uppercase().filter(|c| !c.is_whitespace()));
    }
    texts.iter().all(|text| text.chars().count() <= 255).then_some((rest, texts))
}

/// A rule as the file has it, until all of its block is read.
struct Draft<'x> {
    tag: &'x str,
    formulas: Vec<String>,
    /// The format that stands in the rule itself, as in the part that Excel 2010 added.
    dxf: Option<Dxf>,
}

impl Draft<'_> {
    /// What the rule asks, and whether it is met where the answer is no. `first` is the name
    /// of the first cell of the box around all areas of the rule, for which its formulas are
    /// written.
    ///
    /// The text of a rule is that in its formula, as measured in Excel for Mac, where
    /// `@text` said something else. The standard has the formula for rules of the type
    /// `expression` alone (§18.3.1.10), but Excel writes one for each of these. Without one it
    /// shows no such rule, which was measured too. Here `@text` is looked for then: it says
    /// plainly what is meant, and the standard asks for no formula. Whether a cell is blank or
    /// has an error goes by the type of the rule alone: `LEN(TRIM(A1))>0` is not true of an
    /// error, and Excel shows the rule there all the same.
    fn asks(&self, first: &str) -> Option<(Asks, bool)> {
        let kind = attr_val(self.tag, "type")?;
        let not = kind.starts_with("not");
        let formula = |place: usize| constant(self.formulas.get(place)?);
        let asks = match kind {
            "cellIs" => {
                let accepted = match attr_val(self.tag, "operator")? {
                    "lessThan" => [true, false, false],
                    "lessThanOrEqual" => [true, true, false],
                    "equal" => [false, true, false],
                    "notEqual" => [true, false, true],
                    "greaterThanOrEqual" => [false, true, true],
                    "greaterThan" => [false, false, true],
                    between @ ("between" | "notBetween") => {
                        return Some((Asks::Between(formula(0)?, formula(1)?), between == "notBetween"));
                    }
                    _ => return None,
                };
                Asks::Compared(accepted, formula(0)?)
            }
            "containsBlanks" | "notContainsBlanks" => Asks::Blank,
            "containsErrors" | "notContainsErrors" => Asks::Error,
            "containsText" | "notContainsText" => Asks::Contains(globs(&self.text(kind, first)?)),
            "beginsWith" => Asks::Begins(self.text(kind, first)?),
            "endsWith" => Asks::Ends(self.text(kind, first)?),
            _ => return None,
        };
        Some((asks, not))
    }

    /// The text that a rule of a `kind` looks for. Its formula has to be one that Excel
    /// writes, for the cell `first`: any other can ask for anything.
    fn text(&self, kind: &str, first: &str) -> Option<String> {
        let Some(formula) = self.formulas.first() else { return Some(decode_char_refs(attr_val(self.tag, "text")?)) };
        let (rest, texts) = split_texts(formula)?;
        let text = texts.first()?;
        let begins = |function| {
            let length = text.encode_utf16().count();
            [format!("{function}({first},{length})=\""), format!("{function}({first},LEN(\"))=\"")].contains(&rest)
        };
        let is_known = match kind {
            "containsText" => rest == format!("NOT(ISERROR(SEARCH(\",{first})))"),
            "notContainsText" => rest == format!("ISERROR(SEARCH(\",{first}))"),
            "beginsWith" => begins("LEFT"),
            _ => begins("RIGHT"),
        };
        (is_known && texts.iter().all(|other| other == text)).then(|| text.clone())
    }
}

/// What a text stands for where it is looked for: "To search for an actual question mark or
/// asterisk, that character shall be preceded by a tilde" (§18.17.7.285).
fn globs(text: &str) -> Vec<Glob> {
    let mut chars = folded(text).peekable();
    let mut globs = Vec::new();
    while let Some(c) = chars.next() {
        globs.push(match c {
            '*' => Glob::Any,
            '?' => Glob::One,
            '~' => Glob::Is(chars.next_if(|c| matches!(c, '*' | '?' | '~')).unwrap_or(c)),
            c => Glob::Is(c),
        });
    }
    globs
}

/// Gives a sheet its rules, which stand after its rows. Those with the lowest `@priority` are
/// the strongest (§18.3.1.10). Of two with the same the one that comes first in the file is, as
/// measured in Excel for Mac.
pub(super) fn read_rules(index: &mut SheetIndex, formats: &CellFormats, colors: &ColorCtx) {
    let xml = &index.xml[index.sheet_data.end..];
    // Each rule with its priority and the place of its areas in `blocks`.
    let mut found: Vec<(i32, usize, Rule)> = Vec::new();
    let mut blocks: Vec<Vec<MergeRegion>> = Vec::new();
    let (mut drafts, mut sqref, mut is_newer): (Vec<Draft>, _, _) = (Vec::new(), "", false);
    let (mut from, mut dxf_from, mut areas_left, no_styles) = (0, None, MOST_AREAS, Stylesheet::default());
    while let Some((start, end)) = next_tag(xml, from) {
        from = end + 1;
        let Ok(tag) = std::str::from_utf8(&xml[start..from]) else { continue };
        let content = || xml[from..].split(|&byte| byte == b'<').next().and_then(|text| std::str::from_utf8(text).ok()).unwrap_or("");
        match tag_name(tag.as_bytes()) {
            (b"conditionalFormatting", false) => (sqref, is_newer) = (attr_val(tag, "sqref").unwrap_or(""), false),
            (b"cfRule", false) if found.len() + drafts.len() < MOST_RULES => {
                drafts.push(Draft { tag, formulas: Vec::new(), dxf: None });
            }
            (b"formula" | b"f", false) => {
                let Some(rule) = drafts.last_mut() else { continue };
                rule.formulas.push(decode_char_refs(content()));
            }
            (b"dxf", false) => dxf_from = Some(start),
            (b"dxf", true) => {
                let (Some(rule), Some(start)) = (drafts.last_mut(), dxf_from.take()) else { continue };
                let dxf: Option<DifferentialFormat> = read_element(xml_reader(&xml[start..from]), b"dxf");
                // What it looks like does not matter, only what it is about ([`Dxf::bits`]).
                let mut codes = NumberFormats::new(&no_styles, false);
                rule.dxf = dxf.map(|dxf| Dxf::read(&dxf, colors, &Cell::new(0), &mut codes));
            }
            // The areas come after the rules in the part that Excel 2010 added.
            (b"sqref", false) => (sqref, is_newer) = (content(), true),
            (b"conditionalFormatting", true) => {
                let areas: Vec<_> = sqref.split_whitespace().filter_map(parse_merge_ref).take(areas_left).collect();
                areas_left -= areas.len();
                let row = areas.iter().map(|area| area.min_row).min().unwrap_or(1);
                let first = format!("{}{row}", col_letters(areas.iter().map(|area| area.min_col).min().unwrap_or(1)));
                for draft in drafts.drain(..) {
                    let attribute = |name| attr_val(draft.tag, name);
                    if matches!(attribute("type"), Some("colorScale" | "dataBar" | "iconSet")) {
                        continue;
                    }
                    let (asks, not) = draft.asks(&first).filter(|_| !is_newer).unzip();
                    let named = || formats.dxfs.get(attribute("dxfId")?.parse::<usize>().ok()?).cloned();
                    let rule = Rule {
                        asks,
                        not: not == Some(true),
                        stops: attr_bool_on(draft.tag, "stopIfTrue"),
                        dxf: draft.dxf.map(Rc::new).or_else(named).unwrap_or_default(),
                    };
                    let priority = attribute("priority").and_then(|priority| priority.parse().ok()).unwrap_or(i32::MAX);
                    found.push((priority, blocks.len(), rule));
                }
                blocks.push(areas);
            }
            _ => {}
        }
    }
    if found.is_empty() {
        return;
    }
    found.sort_by_key(|(priority, ..)| *priority);
    let areas = (0..).zip(&found).flat_map(|(place, (_, block, _))| blocks[*block].iter().map(move |area| (*area, place)));
    let areas = areas.take(MOST_AREAS).collect();
    index.rules = Rc::new(Rules { list: found.into_iter().map(|(.., rule)| rule).collect(), areas });
}
