//! Formulas (§18.17) that come to one value for a cell: how one is read, and what it comes to
//! in each cell.
//!
//! It is kept in the order in which it is worked out, so that neither takes a function that
//! calls itself, however deep the brackets in it are. What a name stands for ([`Names`]) is read
//! in its place, and a name in that too, a few times.
//!
//! What it reads are cells of any sheet of the workbook, with the values that the file stores.
//! A range of them, or a column of a table, is only taken by `SUM`, `MIN`, `MAX` and `AVERAGE`.
//! Declared: what asks for more is not known. That is a range for anything else, one of whole
//! columns or rows or of very many cells ([`Totals::of`]), other parts of a table
//! (`T[#Totals]`), another file, a function that is not among the [`FUNCTIONS`], and a cell
//! whose formula has no result in the file. What is worked out from something that is not known
//! is not known either. `IF` leaves out the choice that it does not take, and `AND` and `OR`
//! look at all that they have, as in Excel.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::engine::numfmt::{date_of, day_0, day_of, weekday_of, MAX_CELL_CHARS};
use crate::field::DateTime;

use super::merges::MergeRegion;
use super::model::{parse_a1, serial_of, CellValue, MAX_ADDRESSABLE_COL, MAX_ADDRESSABLE_ROW};
use super::names::{Names, MOST_NAMES};

use CellValue::{Bool, Empty, Error, Number, Text, Unknown};
use Operation::*;

/// The longest formula that is read. Excel takes none that is longer.
pub(super) const LONGEST: usize = 8192;

/// The most characters of a text in a formula, as in Excel.
const MOST_IN_TEXT: usize = 255;

/// What it costs in letters ([`Cells::spend`]) to work with a text besides those that it has,
/// and to write out the digits of a number.
const TAKEN: usize = 32;
const WRITTEN: usize = 128;

/// The most rows of a range that is read. Each is looked for by itself, and all rules of a page
/// share what that may cost.
const MOST_ROWS: u32 = 2048;

/// A formula in the order in which it is worked out: each operation after what it works on.
#[derive(Debug, PartialEq)]
pub(super) struct Formula(Box<[Part]>);

#[derive(Debug, PartialEq)]
enum Part {
    Value(CellValue),
    /// The cell of a sheet, which is given by its place in the workbook.
    Cell { sheet: u32, at: Corner },
    /// Those between two of them.
    Range { sheet: u32, corners: [Corner; 2] },
    /// What to do with so many of the last values, which it takes the place of.
    Do(Operation, u8),
}

/// A row or a column, counted from 0.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Along {
    At(u32),
    /// So many after that of the cell that the formula is worked out for.
    ///
    /// Declared, not measured in Excel: after the last one comes the first. A sheet has no
    /// other name for the row above when a formula is written for the first row, so
    /// `A1048576` is how "the cell above" stands in a file there.
    After(u32),
}

/// The row and the column of a cell.
type Corner = (Along, Along);

impl Along {
    /// Its number from 1 on for the cell at `own`, among `all` of them.
    fn of(self, own: u32, all: u32) -> u32 {
        1 + match self {
            Along::At(place) => place,
            Along::After(places) => (own - 1 + places) % all,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Operation {
    /// Whether the first value is less than the second, equal to it, or greater.
    Compare([bool; 3]),
    Join,
    Add,
    Subtract,
    Multiply,
    Divide,
    Raise,
    Negate,
    Percent,
    /// One that is not known: a range between anything but two cells (`:`), and other functions.
    Other,
    And, Or, Not, If, True, False,
    IsBlank, IsNumber, IsText, IsError, IsErr, IsNa,
    Len, Trim, Left, Right, Mid, Upper, Lower, Exact, Search, Find,
    Row, Column, Mod, Abs, Int, Round, IsEven, IsOdd,
    Today, Now, Day, Month, Year, Weekday, Date, EDate,
    Hyperlink,
    Sum, Min, Max, Average,
}

/// The functions (§18.17.7) that are known, each with the fewest and the most arguments that
/// it takes.
const FUNCTIONS: [(&str, Operation, u8, u8); 43] = [
    ("AND", And, 1, 255), ("OR", Or, 1, 255), ("NOT", Not, 1, 1), ("IF", If, 2, 3), ("TRUE", True, 0, 0), ("FALSE", False, 0, 0),
    ("ISBLANK", IsBlank, 1, 1), ("ISNUMBER", IsNumber, 1, 1), ("ISTEXT", IsText, 1, 1),
    ("ISERROR", IsError, 1, 1), ("ISERR", IsErr, 1, 1), ("ISNA", IsNa, 1, 1),
    ("LEN", Len, 1, 1), ("TRIM", Trim, 1, 1), ("LEFT", Left, 1, 2), ("RIGHT", Right, 1, 2), ("MID", Mid, 3, 3),
    ("UPPER", Upper, 1, 1), ("LOWER", Lower, 1, 1), ("EXACT", Exact, 2, 2), ("SEARCH", Search, 2, 3), ("FIND", Find, 2, 3),
    ("ROW", Row, 0, 1), ("COLUMN", Column, 0, 1), ("MOD", Mod, 2, 2), ("ABS", Abs, 1, 1), ("INT", Int, 1, 1), ("ROUND", Round, 2, 2),
    ("ISEVEN", IsEven, 1, 1), ("ISODD", IsOdd, 1, 1),
    ("TODAY", Today, 0, 0), ("NOW", Now, 0, 0), ("DAY", Day, 1, 1), ("MONTH", Month, 1, 1), ("YEAR", Year, 1, 1),
    ("WEEKDAY", Weekday, 1, 2), ("DATE", Date, 3, 3), ("EDATE", EDate, 2, 2),
    ("HYPERLINK", Hyperlink, 1, 2),
    ("SUM", Sum, 1, 255), ("MIN", Min, 1, 255), ("MAX", Max, 1, 255), ("AVERAGE", Average, 1, 255),
];

impl Operation {
    /// How early an operator goes (§18.17.2.2): the greater of two is first, and the left one
    /// of two that are alike. A minus in front goes before all others, so that `-2^2` is 4.
    fn strength(self) -> u8 {
        match self {
            Compare(_) => 1,
            Join => 2,
            Add | Subtract => 3,
            Multiply | Divide => 4,
            Raise => 5,
            Negate => 6,
            _ => 7,
        }
    }
}

/// What has begun in a formula and is not over.
enum Open {
    Bracket,
    Operator(Operation),
    /// A function with the fewest and the most arguments it can have, and how many of them
    /// have ended.
    Call(Operation, u8, u8, u8),
}

const BLANKS: [char; 4] = [' ', '\t', '\r', '\n'];

impl Formula {
    /// The `formula` of the cell in a row and a column, `first`, of the sheet at place `own`
    /// among those of `names`. `None` if it is none that Excel would write, is too long or has
    /// something in it that would have to be more than one value.
    pub(super) fn read(formula: &str, own: usize, first: (u32, u32), names: &Names) -> Option<Self> {
        let mut parts = Vec::new();
        Formula::read_into(&mut parts, formula, &Place { own, first, names, follows: MOST_NAMES })?;
        Some(Formula(parts.into()))
    }

    /// Puts the `parts` of the `formula` at a place behind those that are there.
    fn read_into(parts: &mut Vec<Part>, formula: &str, place: &Place) -> Option<()> {
        let mut rest = Some(formula).filter(|formula| formula.len() <= LONGEST)?;
        let mut open = Vec::new();
        // Whether a value has to come next, or something that goes on after one.
        let mut wants_value = true;
        loop {
            rest = rest.trim_start_matches(BLANKS);
            let Some(c) = rest.chars().next() else { break };
            if wants_value {
                match (c, open.last()) {
                    ('+', _) => rest = &rest[1..],
                    ('-', _) => {
                        open.push(Open::Operator(Negate));
                        rest = &rest[1..];
                    }
                    ('(', _) => {
                        open.push(Open::Bracket);
                        rest = &rest[1..];
                    }
                    (')', Some(&Open::Call(function, fewest, _, 0))) => {
                        if fewest > 0 {
                            return None;
                        }
                        open.pop();
                        parts.push(Part::Do(function, 0));
                        (rest, wants_value) = (&rest[1..], false);
                    }
                    // An argument that is left out.
                    (',' | ')', Some(Open::Call(..))) => {
                        parts.push(Part::Value(Empty));
                        wants_value = false;
                    }
                    _ => {
                        let (name, after) = word(rest);
                        if let Some(after) = after.strip_prefix('(').filter(|_| !name.is_empty()) {
                            let known = FUNCTIONS.iter().find(|(function, ..)| name.eq_ignore_ascii_case(function));
                            let (_, function, fewest, most) = *known.unwrap_or(&("", Other, 0, u8::MAX));
                            open.push(Open::Call(function, fewest, most, 0));
                            rest = after;
                        } else {
                            (rest, wants_value) = (value(parts, rest, place)?, false);
                        }
                    }
                }
                continue;
            }
            let (operator, len) = match (c, rest[c.len_utf8()..].chars().next()) {
                ('%', _) => {
                    parts.push(Part::Do(Percent, 1));
                    rest = &rest[1..];
                    continue;
                }
                (',' | ')', _) => {
                    end(&mut open, parts, 0);
                    match (c, open.pop()?) {
                        (',', Open::Call(function, fewest, most, count)) if count + 1 < most => {
                            open.push(Open::Call(function, fewest, most, count + 1));
                            wants_value = true;
                        }
                        (')', Open::Call(function, fewest, most, count)) if (fewest..=most).contains(&(count + 1)) => {
                            parts.push(Part::Do(function, count + 1));
                        }
                        (')', Open::Bracket) => {}
                        _ => return None,
                    }
                    rest = &rest[1..];
                    continue;
                }
                ('<', Some('=')) => (Compare([true, true, false]), 2),
                ('<', Some('>')) => (Compare([true, false, true]), 2),
                ('>', Some('=')) => (Compare([false, true, true]), 2),
                ('<', _) => (Compare([true, false, false]), 1),
                ('=', _) => (Compare([false, true, false]), 1),
                ('>', _) => (Compare([false, false, true]), 1),
                ('&', _) => (Join, 1),
                ('+', _) => (Add, 1),
                ('-', _) => (Subtract, 1),
                ('*', _) => (Multiply, 1),
                ('/', _) => (Divide, 1),
                ('^', _) => (Raise, 1),
                (':', _) => (Other, 1),
                _ => return None,
            };
            end(&mut open, parts, operator.strength());
            open.push(Open::Operator(operator));
            (rest, wants_value) = (&rest[len..], true);
        }
        end(&mut open, parts, 0);
        (!wants_value && open.is_empty()).then_some(())
    }

    /// How many values and operations it has.
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether it is true in the cell in a row and a column, `at`, and `None` if that is not
    /// known. With it goes the last column up to which that is so in all cells of the row, if
    /// they hold nothing.
    ///
    /// Measured in Excel for Mac: a number is true unless it is 0, and of the texts only
    /// `TRUE` is.
    pub(super) fn holds(&self, at: (u32, u32), cells: &dyn Cells) -> (Option<bool>, u32) {
        let (value, last) = self.value(at, cells);
        let holds = match truth(&value) {
            Ok(holds) => Some(holds),
            Err(Error(_)) => Some(false),
            Err(_) => None,
        };
        (holds, last)
    }

    /// The number that it comes to in the cell in a row and a column, `at`. If there is none,
    /// the error, or that it is not known.
    pub(super) fn number(&self, at: (u32, u32), cells: &dyn Cells) -> Result<f64, CellValue> {
        number(&self.value(at, cells).0)
    }

    /// The first argument of a formula that is `HYPERLINK` (§18.17.7.142) as a whole, which is
    /// where it leads.
    pub(super) fn address(self) -> Option<Formula> {
        let mut parts = self.0.into_vec();
        let Some(Part::Do(Hyperlink, count)) = parts.pop() else { return None };
        // Each argument ends with the operation that all of it goes into, or is one value.
        for _ in 1..count {
            let mut missing = 1;
            while missing > 0 {
                missing -= 1;
                if let Part::Do(_, count) = parts.pop()? {
                    missing += count;
                }
            }
        }
        Some(Formula(parts.into()))
    }

    /// What it comes to, with the last column as in [`Self::holds`].
    pub(super) fn value(&self, (row, col): (u32, u32), cells: &dyn Cells) -> (CellValue, u32) {
        let mut last = MAX_ADDRESSABLE_COL;
        let cell = |(down, across): Corner| (down.of(row, MAX_ADDRESSABLE_ROW), across.of(col, MAX_ADDRESSABLE_COL));
        if !cells.spend(self.len(), 0) {
            return (Unknown, last);
        }
        let mut stack: Vec<Operand> = Vec::with_capacity(self.len().min(16));
        for part in &self.0 {
            let operand = match part {
                Part::Value(value) => Operand { value: value.clone(), at: None, range: None },
                Part::Cell { sheet, at: corner } => {
                    let at = cell(*corner);
                    let (value, same) = cells.value(*sheet as usize, at);
                    if let Along::After(_) = corner.1 {
                        last = last.min(col + (same - at.1));
                    }
                    Operand { value, at: Some(at), range: None }
                }
                Part::Range { sheet, corners } => {
                    let [one, other] = corners.map(cell);
                    if corners.iter().any(|(_, across)| matches!(across, Along::After(_))) {
                        last = col;
                    }
                    let range = MergeRegion {
                        min_row: one.0.min(other.0),
                        min_col: one.1.min(other.1),
                        max_row: one.0.max(other.0),
                        max_col: one.1.max(other.1),
                    };
                    Operand { value: Unknown, at: None, range: Some((*sheet as usize, range)) }
                }
                Part::Do(operation, count) => {
                    if *operation == Column {
                        last = col;
                    }
                    let from = stack.len() - usize::from(*count);
                    let value = operation.result(&stack[from..], (row, col), cells).unwrap_or_else(|none| none);
                    stack.truncate(from);
                    Operand { value, at: None, range: None }
                }
            };
            stack.push(operand);
        }
        (stack.pop().map_or(Unknown, |operand| operand.value), last)
    }
}

/// Puts the operators that have begun last and are no weaker than `least` behind their
/// values.
fn end(open: &mut Vec<Open>, parts: &mut Vec<Part>, least: u8) {
    while let Some(&Open::Operator(operator)) = open.last().filter(|open| matches!(open, Open::Operator(o) if o.strength() >= least)) {
        parts.push(Part::Do(operator, if operator == Negate { 1 } else { 2 }));
        open.pop();
    }
}

/// The name, the reference or the number that `rest` begins with, and what comes after it.
fn word(rest: &str) -> (&str, &str) {
    rest.split_at(rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '\\' | '?'))).unwrap_or(rest.len()))
}

/// What stands between the quote that `rest` begins with and the next one, and what comes
/// after it. Two of them are one that is part of it.
pub(super) fn quoted(rest: &str) -> Option<(String, &str)> {
    let quote = rest.chars().next()?;
    let mut inside = String::new();
    let mut chars = rest[1..].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == quote && chars.next_if(|(_, next)| *next == quote).is_none() {
            return Some((inside, &rest[at + 2..]));
        }
        inside.push(c);
    }
    None
}

/// The name of the column in the brackets that `rest` begins with, and what comes after it. A
/// quote stands before a character that means something else there. `None` if they name more
/// than one column, or another part of a table.
fn column(rest: &str) -> Option<(String, &str)> {
    let mut name = String::new();
    let mut chars = rest.strip_prefix('[')?.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            ']' => return Some((name, &rest[at + 2..])),
            '[' | '#' | '@' => return None,
            '\'' => name.push(chars.next()?.1),
            _ => name.push(c),
        }
    }
    None
}

/// Where a formula stands.
struct Place<'a> {
    /// The place of its sheet among those of `names`, and the row and the column of its cell.
    own: usize,
    first: (u32, u32),
    names: &'a Names<'a>,
    /// How many names can still be followed.
    follows: usize,
}

/// Puts the constant (§18.17.2.1) or the reference (§18.17.2.3) that `rest` begins with behind
/// the `parts`, and gives what comes after it.
fn value<'a>(parts: &mut Vec<Part>, rest: &'a str, place: &Place) -> Option<&'a str> {
    let &Place { own, first, names, follows } = place;
    let mut is = |value: CellValue, after: &'a str| {
        parts.push(Part::Value(value));
        Some(after)
    };
    let quote = rest.chars().next()?;
    if quote == '"' {
        let (text, after) = quoted(rest).filter(|(text, _)| text.chars().count() <= MOST_IN_TEXT)?;
        return is(Text(text.into()), after);
    }
    if quote.is_ascii_digit() || quote == '.' {
        let digits = |text: &str| text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
        let mut len = digits(rest);
        if rest[len..].starts_with('.') {
            len += 1 + digits(&rest[len + 1..]);
        }
        if let Some(power) = rest[len..].strip_prefix(['e', 'E']) {
            let sign = usize::from(power.starts_with(['+', '-']));
            let digits = digits(&power[sign..]);
            len += if digits > 0 { 1 + sign + digits } else { 0 };
        }
        let number = rest[..len].parse().ok().filter(|number: &f64| number.is_finite())?;
        return is(Number(number), &rest[len..]);
    }
    // With the name of the sheet that it was on.
    let mut error = |rest: &'a str| {
        let known = ["#DIV/0!", "#N/A", "#NAME?", "#NULL!", "#NUM!", "#REF!", "#VALUE!"];
        let error = known.into_iter().find(|error| rest.starts_with(error))?;
        // What was taken away with its sheet still has the name of its cell.
        is(Error(error.into()), word(&rest[error.len()..]).1)
    };
    let (name, after) = match quote {
        '#' => return error(rest),
        '\'' => quoted(rest)?,
        _ => (word(rest).0.to_string(), word(rest).1),
    };
    let (sheet, name, after) = match after.strip_prefix('!') {
        Some(after) if after.starts_with('#') => return error(after),
        Some(after) => (names.sheet(&name), word(after).0, word(after).1),
        None if quote == '\'' => return None,
        None if name.eq_ignore_ascii_case("TRUE") => return is(Bool(true), after),
        None if name.eq_ignore_ascii_case("FALSE") => return is(Bool(false), after),
        None => (Some(own), word(rest).0, after),
    };
    if name.is_empty() {
        return None;
    }
    if after.starts_with('[') {
        let (column, after) = column(after)?;
        let Some((sheet, cells)) = names.column(name, &column) else { return is(Unknown, after) };
        let corners = [(cells.min_row, cells.min_col), (cells.max_row, cells.max_col)].map(|(row, col)| (Along::At(row - 1), Along::At(col - 1)));
        parts.push(Part::Range { sheet: sheet as u32, corners });
        return Some(after);
    }
    let Some(own) = sheet else { return is(Unknown, after) };
    let sheet = own as u32;
    let cell = |name: &str| -> Option<Corner> {
        let col = name.strip_prefix('$').unwrap_or(name);
        let (at, is_fixed) = (parse_a1(col)?, (col.len() < name.len(), col.contains('$')));
        let along = |at: u32, first: u32, all: u32, is_fixed: bool| if is_fixed { Along::At(at - 1) } else { Along::After((at + all - first) % all) };
        Some((along(at.1, first.0, MAX_ADDRESSABLE_ROW, is_fixed.1), along(at.0, first.1, MAX_ADDRESSABLE_COL, is_fixed.0)))
    };
    if let Some(at) = cell(name) {
        let to = after.strip_prefix(':').map(word).filter(|(_, end)| !end.starts_with(['(', '!', '[']));
        let Some((to, end)) = to.and_then(|(to, end)| Some((cell(to)?, end))) else {
            parts.push(Part::Cell { sheet, at });
            return Some(after);
        };
        parts.push(Part::Range { sheet, corners: [at, to] });
        return Some(end);
    }
    // In what a name stands for, a cell that is not fixed is written as for A1.
    let from = parts.len();
    let mut follow = || Formula::read_into(parts, &names.defined(name, own)?, &Place { own, first: (1, 1), names, follows: follows.checked_sub(1)? });
    if follow().is_none() {
        parts.truncate(from);
        parts.push(Part::Value(Unknown));
    }
    Some(after)
}

/// What a formula asks for while it is worked out.
pub(super) trait Cells {
    /// What the cell in a row and a column of the sheet at a place of the workbook holds. If
    /// that is nothing, also the last column up to which none after it holds anything, else
    /// its own.
    fn value(&self, sheet: usize, at: (u32, u32)) -> (CellValue, u32);

    /// The serial number of the time now, if that is known.
    fn now(&self) -> Option<f64>;

    /// Whether the dates count from 1904 (§18.2.28).
    fn date1904(&self) -> bool;

    /// Whether so many parts of formulas can still be worked out and so many letters read. If
    /// so they are taken from what is left.
    fn spend(&self, parts: usize, letters: usize) -> bool;

    /// What the numbers in a range of the sheet at a place come to ([`Totals::of`]).
    fn totals(&self, sheet: usize, range: MergeRegion) -> Result<Totals, CellValue>;
}

/// What some numbers come to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Totals {
    count: f64,
    sum: f64,
    least: f64,
    most: f64,
}

impl Totals {
    const NONE: Totals = Totals { count: 0.0, sum: 0.0, least: f64::INFINITY, most: f64::NEG_INFINITY };

    fn and(self, other: Totals) -> Totals {
        Totals {
            count: self.count + other.count,
            sum: self.sum + other.sum,
            least: self.least.min(other.least),
            most: self.most.max(other.most),
        }
    }

    fn and_number(self, number: f64) -> Totals {
        self.and(Totals { count: 1.0, sum: number, least: number, most: number })
    }

    /// Those of the numbers in a range. Texts and truth values in cells do not count
    /// (§18.17.7.306). An error in one comes out.
    ///
    /// Declared: that of a range of more than [`MOST_ROWS`], or of more cells than can still be
    /// looked at, is not known.
    pub(super) fn of(cells: &dyn Cells, sheet: usize, range: MergeRegion) -> Result<Totals, CellValue> {
        let MergeRegion { min_row, min_col, max_row, max_col } = range;
        let (rows, cols) = (max_row - min_row + 1, max_col - min_col + 1);
        if rows > MOST_ROWS || !cells.spend(TAKEN + (rows * cols) as usize, 0) {
            return Err(Unknown);
        }
        let mut totals = Totals::NONE;
        for row in min_row..=max_row {
            let mut col = min_col;
            while col <= max_col {
                let (value, last) = cells.value(sheet, (row, col));
                match known(&value)? {
                    Number(number) => totals = totals.and_number(*number),
                    _ => col = last,
                }
                col += 1;
            }
        }
        Ok(totals)
    }
}

/// Something that an operation works on.
struct Operand {
    value: CellValue,
    /// The row and the column of the cell that it was read from, if any.
    at: Option<(u32, u32)>,
    /// The cells that it stands for, and the place of their sheet, if it is a range. It has no
    /// value then.
    range: Option<(usize, MergeRegion)>,
}

fn error(name: &str) -> CellValue {
    Error(name.into())
}

/// `value`, unless it is an error or not known: that is what comes out then.
fn known(value: &CellValue) -> Result<&CellValue, CellValue> {
    if matches!(value, Error(_) | Unknown) { Err(value.clone()) } else { Ok(value) }
}

/// A value where a truth value is asked for.
fn truth(value: &CellValue) -> Result<bool, CellValue> {
    match known(value)? {
        Bool(is_true) => Ok(*is_true),
        Number(number) => Ok(*number != 0.0),
        Text(text) if text.eq_ignore_ascii_case("TRUE") => Ok(true),
        Text(text) if text.eq_ignore_ascii_case("FALSE") => Ok(false),
        Text(_) => Err(error("#VALUE!")),
        _ => Ok(false),
    }
}

/// A value where a number is asked for.
///
/// Declared: Excel reads a text there as if it were typed into a cell. A plain number is read
/// here as well. Any other text with a digit in it is not known, as it could be a date.
fn number(value: &CellValue) -> Result<f64, CellValue> {
    match known(value)? {
        Number(number) => Ok(*number),
        Bool(is_true) => Ok(f64::from(u8::from(*is_true))),
        Text(text) if !text.contains(|c: char| c.is_ascii_digit()) => Err(error("#VALUE!")),
        Text(text) => text.trim_matches(' ').parse().ok().filter(|number: &f64| number.is_finite()).ok_or(Unknown),
        _ => Ok(0.0),
    }
}

impl Operation {
    /// What it makes of `args`. An error, or that it is not known, comes out as an `Err`. `own`
    /// is the row and the column of the cell that it is for.
    ///
    /// Declared, and not measured in Excel: a sum that would be 0 but for the last digits of
    /// its numbers is not made 0.
    fn result(self, args: &[Operand], own: (u32, u32), cells: &dyn Cells) -> Result<CellValue, CellValue> {
        let read = |letters: usize| if cells.spend(0, letters) { Ok(()) } else { Err(Unknown) };
        let number = |place: usize| {
            let value = &args[place].value;
            if let Text(text) = value {
                read(text.len())?;
            }
            number(value)
        };
        let text = |place: usize| -> Result<Rc<str>, CellValue> {
            let value = known(&args[place].value)?;
            read(TAKEN + if let Text(text) = value { text.len() } else { WRITTEN })?;
            Ok(value.bar_text())
        };
        // A whole number that is not negative, or `other` if it is left out.
        let count = |place: usize, other: usize| match args.get(place) {
            Some(_) => Some(number(place)?.trunc()).filter(|count| *count >= 0.0).map(|count| count as usize).ok_or(error("#VALUE!")),
            None => Ok(other),
        };
        let day_0 = day_0(cells.date1904());
        let day = || day_of(number(0)?, day_0).ok_or(error("#NUM!"));
        // The serial number of the day before a month begins. The months after December are
        // those of the next year.
        let before = |year: f64, month: f64| {
            let months = year * 12.0 + month - 1.0;
            let year = Some((months / 12.0).floor()).filter(|year| (1900.0..10_000.0).contains(year)).ok_or(error("#NUM!"))?;
            let first = DateTime { year: year as i32, month: (months - year * 12.0) as u32 + 1, day: 1, hour: 0, minute: 0, second: 0 };
            Ok(serial_of(first, cells.date1904()) - 1.0)
        };
        let dated = |serial: f64| day_of(serial, day_0).map(|_| Number(serial)).ok_or(error("#NUM!"));

        let result = match self {
            Other => Unknown,
            Compare(accepted) => {
                let (one, other) = (known(&args[0].value)?, known(&args[1].value)?);
                read(match (one, other) {
                    (Text(one), Text(other)) => one.len().min(other.len()),
                    (Number(one), Number(other)) if are_near(*one, *other) => 2 * WRITTEN,
                    _ => 0,
                })?;
                Bool(accepted[(compare(one, other) as i8 + 1) as usize])
            }
            Join => {
                let joined = format!("{}{}", text(0)?, text(1)?);
                if joined.len() > MAX_CELL_CHARS && joined.encode_utf16().count() > MAX_CELL_CHARS {
                    return Err(error("#VALUE!"));
                }
                Text(joined.into())
            }
            Add => Number(number(0)? + number(1)?),
            Subtract => Number(number(0)? - number(1)?),
            Multiply => Number(number(0)? * number(1)?),
            Divide | Mod => {
                let (number, by) = (number(0)?, number(1)?);
                if by == 0.0 {
                    return Err(error("#DIV/0!"));
                }
                Number(if self == Mod { number - by * (number / by).floor() } else { number / by })
            }
            Raise => Number(number(0)?.powf(number(1)?)),
            Negate => Number(-number(0)?),
            Percent => Number(number(0)? / 100.0),

            And | Or => {
                let mut all = None;
                for arg in args {
                    // Those of a cell do not count (§18.17.7.9).
                    if arg.at.is_some() && matches!(arg.value, Text(_) | Empty) {
                        continue;
                    }
                    let truth = truth(&arg.value)?;
                    all = Some(all.map_or(truth, |all| if self == And { all && truth } else { all || truth }));
                }
                Bool(all.ok_or(error("#VALUE!"))?)
            }
            Not => Bool(!truth(&args[0].value)?),
            If => match args.get(if truth(&args[0].value)? { 1 } else { 2 }) {
                Some(Operand { value: Empty, at: None, .. }) => Number(0.0),
                Some(chosen) => chosen.value.clone(),
                None => Bool(false),
            },
            True | False => Bool(self == True),

            IsBlank | IsNumber | IsText | IsError | IsErr | IsNa => Bool(match (self, &args[0].value) {
                (_, Unknown) => return Err(Unknown),
                (IsBlank, Empty) | (IsNumber, Number(_)) | (IsText, Text(_)) | (IsError, Error(_)) => true,
                (IsErr, Error(name)) => &**name != "#N/A",
                (IsNa, Error(name)) => &**name == "#N/A",
                _ => false,
            }),

            // Texts are cut and counted by their UTF-16 units.
            Len => Number(text(0)?.encode_utf16().count() as f64),
            Left | Right | Mid => {
                let units: Vec<u16> = text(0)?.encode_utf16().collect();
                let from = match self {
                    Left => 0,
                    Right => units.len().saturating_sub(count(1, 1)?),
                    _ => count(1, 1)?.checked_sub(1).ok_or(error("#VALUE!"))?.min(units.len()),
                };
                let most = if self == Mid { count(2, 1)? } else { count(1, 1)? };
                Text(String::from_utf16_lossy(&units[from..from.saturating_add(most).min(units.len())]).into())
            }
            Trim => Text(text(0)?.split(' ').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ").into()),
            Upper | Lower => {
                // The letters that would become two stay, such as ß.
                fn alone(mut letters: impl ExactSizeIterator<Item = char>) -> Option<char> {
                    letters.next().filter(|_| letters.len() == 0)
                }
                let case = |c: char| if self == Upper { alone(c.to_uppercase()) } else { alone(c.to_lowercase()) }.unwrap_or(c);
                Text(text(0)?.chars().map(case).collect::<String>().into())
            }
            Exact => Bool(text(0)? == text(1)?),
            Search | Find => {
                let units = |place: usize| -> Result<Vec<u16>, CellValue> {
                    let text = text(place)?;
                    Ok(if self == Find { text.encode_utf16().collect() } else { folded(&text).collect::<String>().encode_utf16().collect() })
                };
                let (sought, within) = (units(0)?, units(1)?);
                let sought = if self == Find { sought.into_iter().map(Glob::Is).collect() } else { globs(&sought) };
                let from = count(2, 1)?.checked_sub(1).filter(|from| *from <= within.len()).ok_or(error("#VALUE!"))?;
                let found = position(&within[from..], &sought, read)?.ok_or(error("#VALUE!"))?;
                Number((from + found + 1) as f64)
            }

            Row | Column => {
                let at = match args.first() {
                    None => own,
                    Some(arg) => arg.at.ok_or_else(|| known(&arg.value).err().unwrap_or(error("#VALUE!")))?,
                };
                Number(f64::from(if self == Row { at.0 } else { at.1 }))
            }
            Abs => Number(number(0)?.abs()),
            Int => Number(number(0)?.floor()),
            Round => {
                let (number, places) = (number(0)?, number(1)?.trunc().clamp(-300.0, 300.0) as i32);
                let power = 10_f64.powi(places);
                let shifted = number * power;
                read(2 * WRITTEN)?;
                // By the digits that Excel has of it: 1.005 is 1.01 with two places.
                Number(if shifted.abs() >= 1e15 { number } else { fifteen_digits(fifteen_digits(shifted).round() / power) })
            }
            IsEven | IsOdd => Bool((number(0)?.trunc() % 2.0 == 0.0) == (self == IsEven)),

            Now | Today => {
                let now = cells.now().ok_or(Unknown)?;
                Number(if self == Today { now.floor() } else { now })
            }
            Day | Month | Year => {
                let (year, month, day) = date_of(day()?);
                Number(f64::from(if self == Day { day } else if self == Month { month } else { year }))
            }
            Weekday => {
                let (since_sunday, kind) = (weekday_of(day()?), count(1, 1)?);
                // The day that a week begins with, and its number.
                let (first, number) = match kind {
                    1 => (0, 1),
                    2 => (1, 1),
                    3 => (1, 0),
                    11..=17 => (kind - 10, 1),
                    _ => return Err(error("#NUM!")),
                };
                Number(((since_sunday + 7 - first % 7) % 7 + number) as f64)
            }
            Date => {
                let year = number(0)?.trunc();
                let year = if (0.0..1900.0).contains(&year) { year + 1900.0 } else { year };
                dated(before(year, number(1)?.trunc())? + number(2)?.trunc())?
            }
            // The same day of a later month, or its last one if it has no such day.
            EDate => {
                let (year, month, date) = date_of(day()?);
                let (year, month) = (f64::from(year), f64::from(month) + number(1)?.trunc());
                let before_it = before(year, month)?;
                let days = before(year, month + 1.0)? - before_it;
                dated(before_it + f64::from(date).min(days))?
            }
            Sum | Min | Max | Average => {
                let mut totals = Totals::NONE;
                for (place, arg) in args.iter().enumerate() {
                    totals = match arg {
                        Operand { range: Some((sheet, range)), .. } => totals.and(cells.totals(*sheet, *range)?),
                        // In a cell only a number counts, as in a range.
                        Operand { at: Some(_), value, .. } if !matches!(known(value)?, Number(_)) => totals,
                        _ => totals.and_number(number(place)?),
                    };
                }
                let Totals { count, sum, least, most } = totals;
                Number(match self {
                    Average if count == 0.0 => return Err(error("#DIV/0!")),
                    Average => sum / count,
                    Min | Max if count == 0.0 => 0.0,
                    Min => least,
                    Max => most,
                    _ => sum,
                })
            }
            // What its cell shows: the text, or the address if there is none.
            Hyperlink => known(&args[args.len() - 1].value)?.clone(),
        };
        match result {
            Number(number) if !number.is_finite() => Err(error("#NUM!")),
            result => Ok(result),
        }
    }
}

/// The characters of a text without their case.
pub(super) fn folded(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().flat_map(crate::fold_char)
}

/// How two values compare that are no errors and are known.
///
/// Measured in Excel for Mac: a number is less than any text, and a text less than a truth
/// value. An empty cell is 0 beside a number, an empty text beside a text and FALSE beside a
/// truth value. Texts are the same whatever their case. Declared: they go by their characters,
/// not by the order of a language.
fn compare(one: &CellValue, other: &CellValue) -> Ordering {
    let kind = |value: &CellValue| match value {
        Bool(_) => 2,
        Text(_) => 1,
        _ => 0,
    };
    match (one, other) {
        (Number(a), Number(b)) => compare_numbers(*a, *b),
        (Text(a), Text(b)) => folded(a).cmp(folded(b)),
        (Bool(a), Bool(b)) => a.cmp(b),
        (Empty, Number(b)) => compare_numbers(0.0, *b),
        (Empty, Text(b)) => 0.cmp(&b.len()),
        (Empty, Bool(b)) => false.cmp(b),
        (Empty, _) => Ordering::Equal,
        (_, Empty) => compare(other, one).reverse(),
        _ => kind(one).cmp(&kind(other)),
    }
}

/// By their first 15 digits, as many as Excel has: 1.1 - 1 is 0.1, as measured.
pub(super) fn compare_numbers(a: f64, b: f64) -> Ordering {
    let digits = |n: f64| if are_near(a, b) { fifteen_digits(n) } else { n };
    digits(a).partial_cmp(&digits(b)).unwrap_or(Ordering::Equal)
}

/// Whether two numbers differ so little that their first 15 digits can be the same.
fn are_near(a: f64, b: f64) -> bool {
    a != b && (a - b).abs() <= a.abs().max(b.abs()) * 1e-13
}

pub(super) fn fifteen_digits(number: f64) -> f64 {
    // A whole number that has no more of them, which most are, need not be written.
    if number.fract() == 0.0 && number.abs() < 1e15 {
        return number;
    }
    format!("{number:.14e}").parse().unwrap_or(number)
}

/// Part of a text that is looked for: "question mark matches any single character; an
/// asterisk matches any sequence of characters" (§18.17.7.285, `SEARCH`).
enum Glob {
    Any,
    One,
    Is(u16),
}

/// What a text stands for where it is looked for: "To search for an actual question mark or
/// asterisk, that character shall be preceded by a tilde" (§18.17.7.285).
fn globs(text: &[u16]) -> Vec<Glob> {
    const ANY: u16 = b'*' as u16;
    const ONE: u16 = b'?' as u16;
    const ITSELF: u16 = b'~' as u16;
    let mut units = text.iter().copied().peekable();
    let mut globs = Vec::new();
    while let Some(unit) = units.next() {
        globs.push(match unit {
            ANY => Glob::Any,
            ONE => Glob::One,
            ITSELF => Glob::Is(units.next_if(|unit| [ANY, ONE, ITSELF].contains(unit)).unwrap_or(unit)),
            unit => Glob::Is(unit),
        });
    }
    globs
}

/// Where in `text` what is `sought` begins, if it is there. `read` is asked for two letters for
/// each step that it takes to say so.
fn position(text: &[u16], sought: &[Glob], read: impl Fn(usize) -> Result<(), CellValue>) -> Result<Option<usize>, CellValue> {
    const AT_ONCE: usize = 32;
    // Where in the text and in what is sought, and where the last `*` was. There could be
    // one before the first character.
    let (mut at, mut next, mut star) = (0, 0, (0, 0));
    let mut start = 0;
    for step in 0_usize.. {
        if step % AT_ONCE == 0 {
            read(2 * AT_ONCE)?;
        }
        match (sought.get(next), text.get(at)) {
            (None, _) => break,
            (Some(Glob::Any), _) => {
                next += 1;
                star = (at, next);
            }
            (Some(Glob::One), Some(_)) => (at, next) = (at + 1, next + 1),
            (Some(Glob::Is(unit)), Some(other)) if unit == other => (at, next) = (at + 1, next + 1),
            // One character further on after the `*`.
            (Some(_), Some(_)) => {
                star.0 += 1;
                if star.1 == 0 {
                    start = star.0;
                }
                (at, next) = star;
            }
            (Some(_), None) => return Ok(None),
        }
    }
    Ok(Some(start))
}
