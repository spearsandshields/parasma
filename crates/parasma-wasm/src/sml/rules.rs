//! The rules of a sheet that give cells a look by what they hold (§18.3.1.18): how they are
//! read, which of them are for a cell, and which of those are met.
//!
//! Most come down to one formula, which is worked out for each cell that the rule is for
//! ([`super::formula`]). The rules for the greatest or the least numbers of a range, and for
//! those above or below its average, go by a limit instead ([`super::limit`]), and those for
//! duplicates by what the other cells hold ([`super::twice`]). A colour scale gives each cell
//! with a number a ground of its own ([`super::scale`]), and has a say in nothing else. A data
//! bar is drawn in such a cell ([`super::bar`]) and has no say in its look, so that the ground
//! of a weaker rule shows behind it. So is an icon ([`super::icons`]), over the bar of another
//! rule. Of several scales a cell shows the strongest one, and so of several bars and of several
//! icon sets. Rules that Excel 2010 added in a part of their own are read as well, and count with
//! the others by their priority. What a bar says there takes the place of what one in the main
//! part does.
//!
//! Whether a cell meets a rule can be impossible to say: wherever a formula needs something that
//! is not known, and for the rules that ask for a date as long as nobody has told what day it is.
//! The cell then shows nothing of what weaker rules say of the same parts of its look, as that
//! could be the wrong thing, and no weaker rule at all if the rule has a `stopIfTrue`. So it is
//! with a limit that is not known and with a scale that has a point that is not, in the cells with
//! a number, and with a rule for duplicates in the cells that could be one. In the place of such a
//! bar no weaker one is drawn, in that of such an icon no weaker icon, and the number shows.
//!
//! A scale, a bar and an icon set have no `stopIfTrue` in Excel, so theirs is not read.

use std::cell::{Cell, LazyCell};
use std::collections::{BTreeMap, HashMap};
use std::iter::Peekable;
use std::rc::Rc;

use ooxml_sml::types::{Color, DifferentialFormat, Stylesheet};

use crate::engine::raw_xml::decode_char_refs;
use crate::engine::typed_xml::{read_element, read_first, xml_reader};

use super::bar::{Bar, Span};
use super::fill::MOST_PATTERNS;
use super::format::{CellFormats, NumberFormats};
use super::formula::{Cells, Formula};
use super::grid::col_letters;
use super::icons::{Icon, Icons};
use super::index::{attr_bool_on, attr_val, next_tag, tag_name, SheetIndex};
use super::limit::Limit;
use super::look::Dxf;
use super::merges::{by_first_row, parse_merge_ref, MergeRegion};
use super::model::{CellValue, ColorCtx, MAX_ADDRESSABLE_COL, WINDOW};
use super::names::Names;
use super::points::{Marks, Points};
use super::reads::{AllFound, Book, Found, Reads};
use super::scale::Scale;
use super::spread::{gather, Keeps, Room, Size, Spread};
use super::text::CellString;

/// The most rules of a sheet that are read, the most areas, and the most pairs of the two.
/// Declared: the later rules and areas show nothing. Of the pairs the weaker rules go without
/// theirs, a rule with all of them or with none.
const MOST_RULES: usize = 16_384;
const MOST_AREAS: usize = 65_536;

/// The most values and operations that the formulas of a sheet have in all. Declared: what the
/// later rules say is not known.
const MOST_PARTS: usize = 1 << 18;

/// The most rules that one cell is asked for, the strongest ones. Declared: the others show
/// nothing in it.
const MOST_ASKED: usize = 100;

#[derive(Debug, PartialEq)]
enum Asks {
    /// This is true of the cells that meet the rule.
    Formula(Formula),
    /// Each cell with a number shows something by where that stands among these points.
    Points(Marks, Shows),
    /// Its numbers on one side of this meet the rule.
    Limit(Limit),
    /// A cell that holds something meets the rule if another one in its areas holds the same,
    /// or, if this is not set, if none does.
    Twice(bool),
}

/// What a rule with points shows. Of several rules with the same a cell shows the strongest.
#[derive(Debug, PartialEq)]
enum Shows {
    Scale(Scale),
    Bar(Bar),
    /// The points are where the groups begin, but for the lowest one.
    Icons(Icons),
}

impl Asks {
    /// What it goes by of the cells in the areas of its rule.
    fn keeps(&self) -> Keeps {
        match self {
            Asks::Formula(_) => Keeps::Nothing,
            Asks::Points(marks, _) => marks.keeps(),
            Asks::Limit(_) => Keeps::Numbers,
            Asks::Twice(_) => Keeps::Cells,
        }
    }

    /// What it finds in `spread`, which has what it [`Self::keeps`].
    fn find(&self, spread: &mut Spread, cells: &dyn Cells) -> Option<Found> {
        Some(match self {
            Asks::Formula(_) => return None,
            Asks::Points(marks, shows) => {
                let mut points = marks.numbers(spread, cells);
                // Measured in Excel for Mac: two points of a scale in the wrong order are taken in
                // the right one, and the colours stay as they are. Declared, not measured: so are
                // three, and those of a bar.
                if let (Ok(points), Shows::Scale(_) | Shows::Bar(_)) = (&mut points, shows) {
                    points.sort_by(f64::total_cmp);
                }
                Found::Points(points)
            }
            Asks::Limit(limit) => Found::Points(limit.ends(spread)),
            Asks::Twice(_) => Found::Twice(spread.twice()),
        })
    }
}

#[derive(Debug, PartialEq)]
struct Rule {
    /// `None` if it is not known.
    asks: Option<Asks>,
    /// What the pass over the sheet finds out for it.
    keeps: Keeps,
    /// "No rules with lower priority shall be applied over this rule, when this rule
    /// evaluates to true" (§18.3.1.10 `@stopIfTrue`).
    stops: bool,
    dxf: Rc<Dxf>,
}

/// The rules of a sheet.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Rules {
    /// The place of the sheet in the workbook.
    pub(super) sheet: usize,
    /// The strongest first.
    list: Vec<Rule>,
    /// Which cells each is for, by its place in `list`.
    areas: Vec<(MergeRegion, u16)>,
}

/// What a rule says of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Says {
    /// That it has the format of the rule.
    Met,
    /// That its ground has this colour, in red, green and blue.
    Ground([u8; 3]),
    /// This cannot be known. It only keeps weaker rules off.
    Unknown,
}

/// A rule that has a say in the look of a cell, by its place, and what it says.
pub(crate) type Shown = (u16, Says);

/// What rules draw in a cell besides its look.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Visual {
    pub(super) bar: Option<Span>,
    pub(super) icon: Option<Icon>,
    /// Whether the value of the cell does not show with it (§18.3.1.28 and §18.3.1.49
    /// `@showValue`). Search, a copy and the formula bar have it all the same. Declared, not
    /// measured: with a bar and an icon either can say so.
    pub(super) hides_value: bool,
}

/// What the rules of a sheet make of a cell.
#[derive(Debug, PartialEq)]
pub(super) struct Ruled {
    /// Those with a say in its look, the strongest first: what they say is known, or they are
    /// stronger than one of which it is.
    pub(super) looks: Vec<Shown>,
    pub(super) visual: Option<Box<Visual>>,
}

fn bar_of(rule: &Rule) -> Option<&Bar> {
    if let Some(Asks::Points(_, Shows::Bar(bar))) = &rule.asks { Some(bar) } else { None }
}

impl Rules {
    /// The format of the rule at a place.
    pub(super) fn format(&self, place: u16) -> &Dxf {
        &self.list[usize::from(place)].dxf
    }

    /// What the bars of the rule at a place look like, if it has any.
    pub(super) fn bar(&self, place: u16) -> Option<&Bar> {
        bar_of(&self.list[usize::from(place)])
    }

    /// The rules for one cell of the sheet, the strongest first.
    fn over(&self, (row, col): (u32, u32)) -> Vec<u16> {
        let mut over: Vec<_> = self.areas.iter().filter(|(area, _)| area.contains(row, col)).map(|(_, place)| *place).collect();
        over.sort_unstable();
        over.dedup();
        over.truncate(MOST_ASKED);
        over
    }

    /// What the rules `asked` make of the cell in a row and a column, `at`. With it goes the last
    /// column up to which that is so in all cells of the row, if they hold nothing.
    fn shown(&self, asked: &[u16], at: (u32, u32), reads: &Reads) -> (Ruled, u32) {
        let (mut shown, mut known, mut last) = (Vec::new(), 0, MAX_ADDRESSABLE_COL);
        let (mut is_scaled, mut has_bar, mut has_icon, mut visual) = (false, false, false, Visual::default());
        for &place in asked {
            let rule = &self.list[usize::from(place)];
            let (says, same) = match &rule.asks {
                None => (Some(Says::Unknown), last),
                Some(Asks::Formula(formula)) => {
                    let (holds, same) = formula.holds(at, reads);
                    (met(holds), same)
                }
                Some(Asks::Limit(limit)) => {
                    let (value, same) = reads.value(self.sheet, at);
                    let placed = placed(&value, || reads.points(place));
                    (placed.and_then(|known| met(known.map(|(ends, number)| limit.holds(ends, number)))), same)
                }
                Some(Asks::Twice(is_twice)) => {
                    let (value, same) = reads.value(self.sheet, at);
                    let holds = if value == CellValue::Empty { Some(false) } else { reads.is_twice(place, at).map(|twice| twice == *is_twice) };
                    (met(holds), same)
                }
                Some(Asks::Points(_, shows)) => {
                    let is_shown = match shows {
                        Shows::Scale(_) => &mut is_scaled,
                        Shows::Bar(_) => &mut has_bar,
                        Shows::Icons(_) => &mut has_icon,
                    };
                    // A weaker one has nothing left to say.
                    if *is_shown {
                        continue;
                    }
                    let (value, same) = reads.value(self.sheet, at);
                    let placed = placed(&value, || reads.points(place));
                    *is_shown = placed.is_some();
                    let says = match (shows, placed) {
                        (Shows::Scale(_), Some(None)) => Some(Says::Unknown),
                        (Shows::Scale(scale), Some(Some((points, number)))) => Some(Says::Ground(scale.color(points, number))),
                        (Shows::Bar(bar), Some(Some((points, number)))) => {
                            visual.bar = Some(bar.span(place, points, number));
                            visual.hides_value |= !bar.shows_value;
                            None
                        }
                        (Shows::Icons(icons), Some(Some((points, number)))) => {
                            visual.icon = icons.of(points, number);
                            visual.hides_value |= !icons.shows_value;
                            None
                        }
                        _ => None,
                    };
                    (says, same)
                }
            };
            last = last.min(same);
            let Some(says) = says else { continue };
            shown.push((place, says));
            if says != Says::Unknown {
                known = shown.len();
            }
            if rule.stops {
                break;
            }
        }
        shown.truncate(known);
        (Ruled { looks: shown, visual: (visual != Visual::default()).then(|| Box::new(visual)) }, last)
    }

    /// What the rules go by of the cells of their sheet, `index`, by one pass over its rows.
    pub(super) fn find(&self, index: &SheetIndex, strings: &[CellString], book: &dyn Book, date1904: bool) -> AllFound {
        let mut spreads: Vec<_> = self.list.iter().map(|rule| Spread::new(rule.keeps)).collect();
        let needed = |place: u16| !matches!(self.list[usize::from(place)].keeps, Keeps::Nothing | Keeps::TooMuch);
        let areas = self.areas.iter().filter(|(_, place)| needed(*place)).copied().collect();
        gather(index, strings, date1904, areas, &mut spreads);
        // They read the cells that they name by themselves, whatever a page has read.
        let reads = Reads::new(self.sheet, &|_| None, book, date1904);
        self.list.iter().zip(&mut spreads).map(|(rule, spread)| rule.asks.as_ref()?.find(spread, &reads)).collect()
    }

    /// What they make of the cell in a row and a column of the sheet.
    pub(super) fn shown_at(&self, at: (u32, u32), reads: &Reads) -> Ruled {
        self.shown(&self.over(at), at, reads).0
    }

    /// For the rows and columns of a page, given by the first and the last.
    pub(super) fn walk<'a>(&'a self, rows: (u32, u32), cols: (u32, u32), reads: &'a Reads<'a>) -> RuleWalk<'a> {
        let mut below: Vec<_> = self.areas.iter().filter(|(area, _)| area.meets(rows, cols)).copied().collect();
        by_first_row(&mut below);
        let none = Stretch { last: cols.1, asked: Vec::new() };
        RuleWalk { rules: self, reads, cols, below: below.into_iter().peekable(), open: Vec::new(), row: rows.0, stretches: vec![none] }
    }
}

/// What a rule says of a cell that meets it or does not, or if that is not known.
fn met(holds: Option<bool>) -> Option<Says> {
    holds.map_or(Some(Says::Unknown), |holds| holds.then_some(Says::Met))
}

/// The points of a scale, a bar or an icon set, or the ends of a limit, and the number of a cell
/// that holds `value`. `None` if the cell shows nothing of them. Inside that is `None` if this
/// cannot be known.
///
/// Measured in Excel for Mac, for scales and limits: only a number counts, and a truth value is
/// none.
/// Declared: a point with an error does as a formula with one, and the rule says nothing.
fn placed<'a>(value: &CellValue, points: impl FnOnce() -> &'a Points) -> Option<Option<(&'a [f64], f64)>> {
    match value {
        CellValue::Number(number) if number.is_finite() => match points() {
            Ok(points) => Some(Some((points, *number))),
            Err(CellValue::Error(_)) => None,
            Err(_) => Some(None),
        },
        CellValue::Unknown => Some(None),
        _ => None,
    }
}

/// For one row of a page after the other from the top, the rules for its cells.
pub(super) struct RuleWalk<'a> {
    rules: &'a Rules,
    reads: &'a Reads<'a>,
    cols: (u32, u32),
    /// The areas that begin further down.
    below: Peekable<std::vec::IntoIter<(MergeRegion, u16)>>,
    /// Those over the row.
    open: Vec<(MergeRegion, u16)>,
    row: u32,
    /// The columns of the page, from left to right.
    stretches: Vec<Stretch>,
}

/// Cells next to each other in a row that the same rules are for.
struct Stretch {
    /// Their last column.
    last: u32,
    asked: Vec<u16>,
}

impl RuleWalk<'_> {
    pub(super) fn go_to(&mut self, row: u32) {
        self.row = row;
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
        let (mut over, mut col, mut steps) = (BTreeMap::new(), self.cols.0, 2 * self.open.len());
        for (next, more, place) in ends {
            if col < next && col <= self.cols.1 {
                let asked: Vec<u16> = over.keys().copied().take(MOST_ASKED).collect();
                steps += asked.len();
                self.stretches.push(Stretch { last: (next - 1).min(self.cols.1), asked });
                col = next;
            }
            let areas = over.entry(place).or_insert(0);
            *areas += more;
            if *areas == 0 {
                over.remove(&place);
            }
        }
        self.spend(steps);
    }

    /// Takes `steps` from those that are left. If there are not so many, there are no rules
    /// from here on.
    fn spend(&mut self, steps: usize) {
        if !self.reads.spend(steps, 0) {
            self.open.clear();
            self.below = Vec::new().into_iter().peekable();
            self.stretches = vec![Stretch { last: self.cols.1, asked: Vec::new() }];
        }
    }

    /// What the rules make of the cell of the row in a column of the page. With it goes the last
    /// column of the page up to which that is so in all cells, if they hold nothing.
    pub(super) fn shown(&self, col: u32) -> (Ruled, u32) {
        let stretch = &self.stretches[self.stretches.partition_point(|stretch| stretch.last < col)];
        let (shown, last) = self.rules.shown(&stretch.asked, (self.row, col), self.reads);
        (shown, last.min(stretch.last))
    }

    /// What they make of any cell of the sheet.
    pub(super) fn shown_at(&mut self, at: (u32, u32)) -> Ruled {
        self.spend(self.rules.areas.len());
        self.rules.shown_at(at, self.reads)
    }

    /// Whether there are any for the cells of the row.
    pub(super) fn has_any(&self) -> bool {
        self.stretches.iter().any(|stretch| !stretch.asked.is_empty())
    }
}

/// A rule as the file has it, until all of its block is read.
#[derive(Default)]
struct Draft<'x> {
    tag: &'x str,
    formulas: Vec<String>,
    /// The points of a scale, a bar or an icon set, each a tag and a value, and its colours, each
    /// with the name of its element.
    points: Vec<(&'x str, String)>,
    colors: Vec<(&'x [u8], String)>,
    /// The tag of a bar, and the id by which the newer part of the file adds to it.
    bar: Option<&'x str>,
    id: Option<&'x str>,
    /// The tag of an icon set, and those of the icons that the rule chooses by itself.
    icon_set: Option<&'x str>,
    icons: Vec<&'x str>,
    /// The format that stands in the rule itself, as in the part that Excel 2010 added.
    dxf: Option<Dxf>,
}

/// This cannot be read, nor can a formula that has it as a value or as an operator.
const NO_FORMULA: &str = ")";

impl Draft<'_> {
    /// The formula that is true of the cells that meet the rule, or one that cannot be read if
    /// it is not known what the rule asks. `first` is the name of the first cell of the box around
    /// all areas of the rule, for which its formulas are written, and `is_formula` says whether
    /// a text is one.
    ///
    /// `None` if the rule lacks something that it cannot do without. Measured in Excel for Mac:
    /// a comparison without a formula shows nothing. Declared, not measured: nor does it keep a
    /// weaker rule off, and so it is with any other rule that lacks its type, its operator, its
    /// period or a formula.
    ///
    /// Measured in Excel for Mac: that a rule for a text goes by its formula, where `@text`
    /// said something else. The standard has the formula for rules of the type `expression`
    /// alone (§18.3.1.10), but Excel writes one for each of these. Without one it shows no
    /// such rule, which was measured too. Here `@text` is looked for then: it says plainly
    /// what is meant, and the standard asks for no formula. Whether a cell is blank or has an
    /// error goes by the type of the rule alone: `LEN(TRIM(A1))>0` is not true of an error,
    /// and Excel shows the rule there all the same. No comparison is true of an error, not
    /// even that it differs. Of two values that a cell is to lie between, either can be the
    /// greater one.
    ///
    /// Measured in Excel for Mac: a week begins on Sunday, the last seven days end with today, and
    /// the time of day does not count. Any number is a date, whatever its format, as in the
    /// formula that Excel writes beside a period. Declared, not measured: a rule goes by its
    /// `@timePeriod` (§18.18.82) alone, also where that formula says something else.
    fn asks(&self, first: &str, is_formula: impl Fn(&str) -> bool) -> Option<String> {
        let kind = attr_val(self.tag, "type")?;
        let formula = |place: usize| self.formulas.get(place).filter(|formula| !formula.trim().is_empty()).cloned();
        // One that is no formula by itself is not to become one in the brackets.
        let operand = |place: usize| formula(place).map(|formula| if is_formula(&formula) { format!("({formula})") } else { NO_FORMULA.into() });
        Some(match kind {
            "expression" => formula(0)?,
            "cellIs" => {
                let one = operand(0)?;
                let compared = match attr_val(self.tag, "operator")? {
                    "lessThan" => "<",
                    "lessThanOrEqual" => "<=",
                    "equal" => "=",
                    "notEqual" => "<>",
                    "greaterThanOrEqual" => ">=",
                    "greaterThan" => ">",
                    between @ ("between" | "notBetween") => {
                        let other = operand(1)?;
                        let is_between = format!("OR(AND({first}>={one},{first}<={other}),AND({first}>={other},{first}<={one}))");
                        return Some(if between == "between" { is_between } else { format!("NOT({is_between})") });
                    }
                    _ => NO_FORMULA,
                };
                format!("{first}{compared}{one}")
            }
            "containsBlanks" => format!("IF(ISERROR({first}),FALSE,LEN(TRIM({first}))=0)"),
            "notContainsBlanks" => format!("IF(ISERROR({first}),TRUE,LEN(TRIM({first}))>0)"),
            "containsErrors" => format!("ISERROR({first})"),
            "notContainsErrors" => format!("NOT(ISERROR({first}))"),
            "containsText" | "notContainsText" | "beginsWith" | "endsWith" => {
                if let Some(formula) = formula(0) {
                    return Some(formula);
                }
                let text = format!("\"{}\"", decode_char_refs(attr_val(self.tag, "text")?).replace('"', "\"\""));
                match kind {
                    "containsText" => format!("NOT(ISERROR(SEARCH({text},{first})))"),
                    "notContainsText" => format!("ISERROR(SEARCH({text},{first}))"),
                    "beginsWith" => format!("LEFT({first},LEN({text}))={text}"),
                    _ => format!("RIGHT({first},LEN({text}))={text}"),
                }
            }
            "timePeriod" => {
                // How many days after today the day of the cell is, how many the Sunday of its
                // week after that of this week, and how many months its month after this one.
                let days = format!("INT({first})-TODAY()");
                let weeks = format!("{days}-WEEKDAY({first})+WEEKDAY(TODAY())");
                let months = format!("12*(YEAR({first})-YEAR(TODAY()))+MONTH({first})-MONTH(TODAY())");
                match attr_val(self.tag, "timePeriod")? {
                    "yesterday" => days + "=-1",
                    "today" => days + "=0",
                    "tomorrow" => days + "=1",
                    "last7Days" => format!("ABS({days}+3)<=3"),
                    "lastWeek" => weeks + "=-7",
                    "thisWeek" => weeks + "=0",
                    "nextWeek" => weeks + "=7",
                    "lastMonth" => months + "=-1",
                    "thisMonth" => months + "=0",
                    "nextMonth" => months + "=1",
                    _ => NO_FORMULA.into(),
                }
            }
            _ => NO_FORMULA.into(),
        })
    }
}

/// Whether the first column of a sheet is the one at its right, by its first view (§18.3.1.87
/// `@rightToLeft`). `head` is what stands before its rows. Declared: the grid and paper show
/// that column at the left all the same, and only data bars go by this.
fn is_right_to_left(head: &[u8]) -> bool {
    let mut from = 0;
    while let Some((start, end)) = next_tag(head, from) {
        from = end + 1;
        if tag_name(&head[start..from]) == (b"sheetView", false) {
            return std::str::from_utf8(&head[start..from]).is_ok_and(|tag| attr_bool_on(tag, "rightToLeft"));
        }
    }
    false
}

/// Gives a sheet its rules, which stand after its rows. Those with the lowest `@priority` are
/// the strongest (§18.3.1.10). Of two with the same the one that comes first in the file is, as
/// measured in Excel for Mac. The sheet is at the place `own` among those of `names`.
///
/// Says where the sparklines of the sheet begin, if it has any. They stand after its rows too, and
/// no other look at all that does is taken for them.
pub(super) fn read_rules(index: &mut SheetIndex, own: usize, names: &Names, formats: &CellFormats, colors: &ColorCtx) -> Option<usize> {
    let xml = &index.xml[index.sheet_data.end..];
    // Each rule with its priority and the place of its areas in `blocks`.
    let mut found: Vec<(i32, usize, Rule)> = Vec::new();
    let mut blocks: Vec<Vec<MergeRegion>> = Vec::new();
    let (mut drafts, mut sqref): (Vec<Draft>, _) = (Vec::new(), "");
    // The places in `found` of the bars of the main part, by their ids.
    let (mut bars, mut is_newer): (HashMap<&str, usize>, _) = (HashMap::new(), false);
    let from_right = LazyCell::new(|| is_right_to_left(&index.xml[..index.sheet_data.start]));
    let (mut from, mut dxf_from, mut areas_left, mut parts_left) = (0, None, MOST_AREAS, MOST_PARTS);
    let (no_styles, patterns) = (Stylesheet::default(), Cell::new(MOST_PATTERNS));
    let mut codes = NumberFormats::new(&no_styles, formats.date1904);
    let mut room = Room::new();
    let mut sparks = None;
    while let Some((start, end)) = next_tag(xml, from) {
        from = end + 1;
        let Ok(tag) = std::str::from_utf8(&xml[start..from]) else { continue };
        let content = || xml[from..].split(|&byte| byte == b'<').next().and_then(|text| std::str::from_utf8(text).ok()).unwrap_or("");
        match tag_name(tag.as_bytes()) {
            (b"sparklineGroups", false) => sparks = sparks.or(Some(index.sheet_data.end + from)),
            // Around all rules of the part that Excel 2010 added.
            (b"conditionalFormattings", false) => is_newer = true,
            (b"conditionalFormatting", false) => sqref = attr_val(tag, "sqref").unwrap_or(""),
            (b"cfRule", false) if found.len() + drafts.len() < MOST_RULES => {
                drafts.push(Draft { tag, ..Draft::default() });
            }
            (b"formula" | b"f", false) => {
                let Some(rule) = drafts.last_mut() else { continue };
                let formula = decode_char_refs(content());
                // The value of a point stands inside it in the part that Excel 2010 added.
                match rule.points.last_mut() {
                    Some((_, value)) => *value = formula,
                    None => rule.formulas.push(formula),
                }
            }
            (b"cfvo", false) => {
                let Some(rule) = drafts.last_mut() else { continue };
                rule.points.push((tag, decode_char_refs(attr_val(tag, "val").unwrap_or(""))));
            }
            // Not one of a format, which a rule with points has none of.
            (name @ (b"color" | b"fillColor" | b"negativeFillColor" | b"borderColor" | b"negativeBorderColor" | b"axisColor"), false) => {
                let Some(rule) = drafts.last_mut().filter(|rule| !rule.points.is_empty()) else { continue };
                let color: Option<Color> = read_first(tag.as_bytes());
                rule.colors.push((name, colors.or(color.as_ref(), WINDOW)));
            }
            (b"dataBar", false) => {
                let Some(rule) = drafts.last_mut() else { continue };
                rule.bar = Some(tag);
            }
            (b"iconSet", false) => {
                let Some(rule) = drafts.last_mut() else { continue };
                rule.icon_set = Some(tag);
            }
            (b"cfIcon", false) => {
                let Some(rule) = drafts.last_mut() else { continue };
                rule.icons.push(tag);
            }
            (b"id", false) => {
                let Some(rule) = drafts.last_mut() else { continue };
                rule.id = Some(content().trim());
            }
            (b"dxf", false) => dxf_from = Some(start),
            (b"dxf", true) => {
                let (Some(rule), Some(start)) = (drafts.last_mut(), dxf_from.take()) else { continue };
                let dxf: Option<DifferentialFormat> = read_element(xml_reader(&xml[start..from]), b"dxf");
                // Declared: a face that only such a format names is not asked for with the
                // others. Excel has no way to choose one there.
                rule.dxf = dxf.map(|dxf| Dxf::read(&dxf, colors, &patterns, &mut codes));
            }
            // The areas come after the rules in the part that Excel 2010 added.
            (b"sqref", false) => sqref = content(),
            (b"conditionalFormatting", true) => {
                let mut named = sqref.split_whitespace().filter_map(parse_merge_ref);
                let areas: Vec<_> = named.by_ref().take(areas_left).collect();
                areas_left -= areas.len();
                let (are_all, size) = (named.next().is_none(), LazyCell::new(|| Size::of(index, &areas)));
                let row = areas.iter().map(|area| area.min_row).min().unwrap_or(1);
                let col = areas.iter().map(|area| area.min_col).min().unwrap_or(1);
                let (first, read) = (format!("{}{row}", col_letters(col)), |formula: &str| Formula::read(formula, own, (row, col), names));
                for draft in drafts.drain(..) {
                    let attribute = |name| attr_val(draft.tag, name);
                    let mut has_parts = |parts: usize| {
                        let left = parts_left.checked_sub(parts);
                        parts_left = left.unwrap_or(parts_left);
                        left.is_some()
                    };
                    let mut within = |mut marks: Marks| {
                        if !has_parts(marks.len()) {
                            marks.forget();
                        }
                        marks
                    };
                    let mut older = None;
                    let (asks, stops, dxf) = match attribute("type") {
                        Some("colorScale") => {
                            // Declared: one without a colour for each of its two or three points
                            // shows nothing and harms nothing, as other rules that lack something.
                            let Some(scale) = Scale::read(draft.points.len(), &draft.colors) else { continue };
                            let marks = within(Marks::read(&draft.points, (row, col), read));
                            (Some(Asks::Points(marks, Shows::Scale(scale))), false, Rc::new(Dxf::of_scale()))
                        }
                        // One that lacks its points or a colour shows nothing either. One of the
                        // newer part takes the place of the bar with its id, areas and all, but
                        // keeps the priority of that. Declared: the first one does, and any other
                        // with that id stands alone, as one whose id leads nowhere.
                        Some("dataBar") => {
                            older = attribute("id").filter(|_| is_newer).and_then(|id| bars.remove(id));
                            let added_to = older.and_then(|place| bar_of(&found[place].2));
                            let bar = draft.bar.filter(|_| draft.points.len() == 2);
                            let Some(bar) = bar.and_then(|tag| Bar::read(tag, &draft.colors, is_newer, added_to, || *from_right)) else { continue };
                            let mut marks = Marks::read(&draft.points, (row, col), read);
                            // Some programs write a point there without its value.
                            if let (false, Some(Asks::Points(known, _))) = (marks.are_read(), older.and_then(|place| found[place].2.asks.take())) {
                                marks = known;
                            }
                            if let Some(id) = draft.id.filter(|_| !is_newer) {
                                bars.insert(id, found.len());
                            }
                            (Some(Asks::Points(within(marks), Shows::Bar(bar))), false, Rc::default())
                        }
                        Some("iconSet") => {
                            let Some(icons) = draft.icon_set.and_then(|tag| Icons::read(tag, &draft.points, &draft.icons)) else { continue };
                            // The first point is not one between two groups, so nobody asks for it.
                            let marks = within(Marks::read(&draft.points[1..], (row, col), read));
                            (Some(Asks::Points(marks, Shows::Icons(icons))), false, Rc::default())
                        }
                        kind => {
                            let asks = match kind {
                                Some("top10" | "aboveAverage") => {
                                    let Some(limit) = Limit::read(draft.tag) else { continue };
                                    Some(Asks::Limit(limit))
                                }
                                Some("duplicateValues") => Some(Asks::Twice(true)),
                                Some("uniqueValues") => Some(Asks::Twice(false)),
                                _ => {
                                    let Some(formula) = draft.asks(&first, |formula| read(formula).is_some()) else { continue };
                                    read(&formula).filter(|formula| has_parts(formula.len())).map(Asks::Formula)
                                }
                            };
                            let named = || formats.dxfs.get(attribute("dxfId")?.parse::<usize>().ok()?).cloned();
                            (
                                asks,
                                attr_bool_on(draft.tag, "stopIfTrue"),
                                draft.dxf.map(Rc::new).or_else(named).unwrap_or_default(),
                            )
                        }
                    };
                    let mut keeps = asks.as_ref().map_or(Keeps::Nothing, Asks::keeps);
                    if keeps != Keeps::Nothing && !(are_all && room.take(*size, keeps)) {
                        keeps = Keeps::TooMuch;
                    }
                    let rule = Rule { asks, keeps, stops, dxf };
                    if let Some(place) = older {
                        found[place] = (found[place].0, blocks.len(), rule);
                        continue;
                    }
                    let priority = attribute("priority").and_then(|priority| priority.parse().ok()).unwrap_or(i32::MAX);
                    found.push((priority, blocks.len(), rule));
                }
                blocks.push(areas);
            }
            _ => {}
        }
    }
    if found.is_empty() {
        return sparks;
    }
    found.sort_by_key(|(priority, ..)| *priority);
    let mut pairs = 0;
    let fits = |(_, block, _): &&(i32, usize, Rule)| {
        pairs += blocks[*block].len();
        pairs <= MOST_AREAS
    };
    found.truncate(found.iter().take_while(fits).count());
    let areas = (0..).zip(&found).flat_map(|(place, (_, block, _))| blocks[*block].iter().map(move |area| (*area, place)));
    let areas = areas.collect();
    index.rules = Rc::new(Rules { sheet: own, list: found.into_iter().map(|(.., rule)| rule).collect(), areas });
    sparks
}
