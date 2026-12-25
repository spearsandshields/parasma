//! The rules of a sheet that give cells a look by what they hold (§18.3.1.18): how they are
//! read, which of them are for a cell, and which of those are met.
//!
//! Each comes down to one formula, which is worked out for each cell that the rule is for
//! ([`super::formula`]). A colour scale gives each cell with a number a ground of its own
//! instead ([`super::scale`]), and has a say in nothing else. Rules that Excel 2010 added in a
//! part of their own are read as well, and count with the others by their priority.
//!
//! Whether a cell meets a rule can be impossible to say. That is so for the rules for the first
//! ten cells of an area, for those above the average and for the ones that are there twice, for
//! those that ask for a span of time, and wherever a formula needs something that is not known.
//! The cell then shows nothing of what weaker rules say of the same parts of its look, as that
//! could be the wrong thing, and no weaker rule at all if the rule has a `stopIfTrue`. So it is
//! with a scale that has a point that is not known, in the cells with a number.
//!
//! Data bars and icon sets are left out altogether. They have no differential format, so there
//! is no part of a look that they could keep others from. Excel gives them no `stopIfTrue`, and
//! none to a scale either.

use std::cell::{Cell, LazyCell};
use std::collections::BTreeMap;
use std::iter::Peekable;
use std::rc::Rc;

use ooxml_sml::types::{Color, DifferentialFormat, Stylesheet};

use crate::engine::color::hex_to_rgb;
use crate::engine::raw_xml::decode_char_refs;
use crate::engine::typed_xml::{read_element, read_first, xml_reader};

use super::fill::MOST_PATTERNS;
use super::format::{CellFormats, NumberFormats};
use super::formula::{Cells, Formula};
use super::grid::col_letters;
use super::index::{attr_bool_on, attr_val, next_tag, tag_name, SheetIndex};
use super::look::Dxf;
use super::merges::{by_first_row, parse_merge_ref, MergeRegion};
use super::model::{CellValue, ColorCtx, MAX_ADDRESSABLE_COL, WINDOW};
use super::reads::{Book, Reads};
use super::scale::{Points, Scale, SheetPoints};
use super::spread::{gather, Room, Size, Spread};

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
    Scale(Scale),
}

impl Asks {
    fn scale(&self) -> Option<&Scale> {
        if let Asks::Scale(scale) = self { Some(scale) } else { None }
    }
}

#[derive(Debug, PartialEq)]
struct Rule {
    /// `None` if it is not known.
    asks: Option<Asks>,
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

impl Rules {
    /// The format of the rule at a place.
    pub(super) fn format(&self, place: u16) -> &Dxf {
        &self.list[usize::from(place)].dxf
    }

    /// The rules for one cell of the sheet, the strongest first.
    fn over(&self, (row, col): (u32, u32)) -> Vec<u16> {
        let mut over: Vec<_> = self.areas.iter().filter(|(area, _)| area.contains(row, col)).map(|(_, place)| *place).collect();
        over.sort_unstable();
        over.dedup();
        over.truncate(MOST_ASKED);
        over
    }

    /// Those of the rules `asked` that have a say in the look of the cell in a row and a
    /// column, `at`: what they say is known, or they are stronger than one of which it is. With
    /// them goes the last column up to which that is so in all cells of the row, if they hold
    /// nothing.
    fn shown(&self, asked: &[u16], at: (u32, u32), reads: &Reads) -> (Vec<Shown>, u32) {
        let (mut shown, mut known, mut last) = (Vec::new(), 0, MAX_ADDRESSABLE_COL);
        let mut is_scaled = false;
        for &place in asked {
            let rule = &self.list[usize::from(place)];
            let (says, same) = match &rule.asks {
                None => (Some(Says::Unknown), last),
                Some(Asks::Formula(formula)) => {
                    let (holds, same) = formula.holds(at, reads);
                    (holds.map_or(Some(Says::Unknown), |holds| holds.then_some(Says::Met)), same)
                }
                // A weaker one has nothing left to say.
                Some(Asks::Scale(_)) if is_scaled => continue,
                Some(Asks::Scale(scale)) => {
                    let (value, same) = reads.value(self.sheet, at);
                    (scaled(scale, &value, || reads.points(place)), same)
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
            is_scaled |= matches!(rule.asks, Some(Asks::Scale(_)));
        }
        shown.truncate(known);
        (shown, last)
    }

    /// Where the points of the scales are in the sheet of the rules, `index`, by one pass over
    /// its rows.
    pub(super) fn points(&self, index: &SheetIndex, strings: &[Rc<str>], book: &dyn Book, date1904: bool) -> SheetPoints {
        let scales: Vec<_> = self.list.iter().map(|rule| rule.asks.as_ref().and_then(Asks::scale)).collect();
        let mut spreads: Vec<_> = scales.iter().map(|scale| Spread::new(scale.is_some_and(Scale::needs_order))).collect();
        let needed = |place: u16| scales[usize::from(place)].is_some_and(Scale::needs_spread);
        let areas = self.areas.iter().filter(|(_, place)| needed(*place)).copied().collect();
        gather(index, strings, date1904, areas, &mut spreads);
        // They read the cells that they name by themselves, whatever a page has read.
        let reads = Reads::new(self.sheet, &|_| None, book, date1904);
        scales.iter().zip(&spreads).map(|(scale, spread)| Some(scale.as_ref()?.points(spread, &reads))).collect()
    }

    /// Those that show in the cell in a row and a column of the sheet.
    pub(super) fn shown_at(&self, at: (u32, u32), reads: &Reads) -> Vec<Shown> {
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

/// What `scale` says of a cell that holds `value`, if its points are at `points`.
///
/// Measured in Excel for Mac: only a number has a colour, and a truth value is none. Declared:
/// a point with an error does as a formula with one, and the scale says nothing.
fn scaled<'a>(scale: &Scale, value: &CellValue, points: impl FnOnce() -> &'a Points) -> Option<Says> {
    match value {
        CellValue::Number(number) if number.is_finite() => match points() {
            Ok(points) => Some(Says::Ground(scale.color(points, *number))),
            Err(CellValue::Error(_)) => None,
            Err(_) => Some(Says::Unknown),
        },
        CellValue::Unknown => Some(Says::Unknown),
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

    /// The rules that show in the cell of the row in a column of the page. With them goes the
    /// last column of the page up to which they do in all cells, if they hold nothing.
    pub(super) fn shown(&self, col: u32) -> (Vec<Shown>, u32) {
        let stretch = &self.stretches[self.stretches.partition_point(|stretch| stretch.last < col)];
        let (shown, last) = self.rules.shown(&stretch.asked, (self.row, col), self.reads);
        (shown, last.min(stretch.last))
    }

    /// Those that show in any cell of the sheet.
    pub(super) fn shown_at(&mut self, at: (u32, u32)) -> Vec<Shown> {
        self.spend(self.rules.areas.len());
        self.rules.shown_at(at, self.reads)
    }

    /// Whether there are any for the cells of the row.
    pub(super) fn has_any(&self) -> bool {
        self.stretches.iter().any(|stretch| !stretch.asked.is_empty())
    }
}

/// A rule as the file has it, until all of its block is read.
struct Draft<'x> {
    tag: &'x str,
    formulas: Vec<String>,
    /// The points of a scale, each a type and a value, and its colours.
    points: Vec<(&'x str, String)>,
    colors: Vec<[u8; 3]>,
    /// The format that stands in the rule itself, as in the part that Excel 2010 added.
    dxf: Option<Dxf>,
}

impl Draft<'_> {
    /// The formula that is true of the cells that meet the rule. `first` is the name of the
    /// first cell of the box around all areas of the rule, for which its formulas are
    /// written, and `is_formula` says whether a text is one.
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
    fn asks(&self, first: &str, is_formula: impl Fn(&str) -> bool) -> Option<String> {
        let kind = attr_val(self.tag, "type")?;
        let operand = |place: usize| Some(self.formulas.get(place)?).filter(|formula| is_formula(formula)).map(|formula| format!("({formula})"));
        Some(match kind {
            "expression" => self.formulas.first()?.clone(),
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
                    _ => return None,
                };
                format!("{first}{compared}{one}")
            }
            "containsBlanks" => format!("IF(ISERROR({first}),FALSE,LEN(TRIM({first}))=0)"),
            "notContainsBlanks" => format!("IF(ISERROR({first}),TRUE,LEN(TRIM({first}))>0)"),
            "containsErrors" => format!("ISERROR({first})"),
            "notContainsErrors" => format!("NOT(ISERROR({first}))"),
            "containsText" | "notContainsText" | "beginsWith" | "endsWith" => {
                if let Some(formula) = self.formulas.first() {
                    return Some(formula.clone());
                }
                let text = format!("\"{}\"", decode_char_refs(attr_val(self.tag, "text")?).replace('"', "\"\""));
                match kind {
                    "containsText" => format!("NOT(ISERROR(SEARCH({text},{first})))"),
                    "notContainsText" => format!("ISERROR(SEARCH({text},{first}))"),
                    "beginsWith" => format!("LEFT({first},LEN({text}))={text}"),
                    _ => format!("RIGHT({first},LEN({text}))={text}"),
                }
            }
            _ => return None,
        })
    }
}

/// Gives a sheet its rules, which stand after its rows. Those with the lowest `@priority` are
/// the strongest (§18.3.1.10). Of two with the same the one that comes first in the file is, as
/// measured in Excel for Mac. The sheet is at the place `own` among those called `sheets`.
pub(super) fn read_rules(index: &mut SheetIndex, own: usize, sheets: &[Rc<str>], formats: &CellFormats, colors: &ColorCtx) {
    let xml = &index.xml[index.sheet_data.end..];
    // Each rule with its priority and the place of its areas in `blocks`.
    let mut found: Vec<(i32, usize, Rule)> = Vec::new();
    let mut blocks: Vec<Vec<MergeRegion>> = Vec::new();
    let (mut drafts, mut sqref): (Vec<Draft>, _) = (Vec::new(), "");
    let (mut from, mut dxf_from, mut areas_left, mut parts_left) = (0, None, MOST_AREAS, MOST_PARTS);
    let (no_styles, patterns) = (Stylesheet::default(), Cell::new(MOST_PATTERNS));
    let mut codes = NumberFormats::new(&no_styles, formats.date1904);
    let mut room = Room::new();
    while let Some((start, end)) = next_tag(xml, from) {
        from = end + 1;
        let Ok(tag) = std::str::from_utf8(&xml[start..from]) else { continue };
        let content = || xml[from..].split(|&byte| byte == b'<').next().and_then(|text| std::str::from_utf8(text).ok()).unwrap_or("");
        match tag_name(tag.as_bytes()) {
            (b"conditionalFormatting", false) => sqref = attr_val(tag, "sqref").unwrap_or(""),
            (b"cfRule", false) if found.len() + drafts.len() < MOST_RULES => {
                drafts.push(Draft { tag, formulas: Vec::new(), points: Vec::new(), colors: Vec::new(), dxf: None });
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
                rule.points.push((attr_val(tag, "type").unwrap_or(""), decode_char_refs(attr_val(tag, "val").unwrap_or(""))));
            }
            // Not one of a format, which a rule with points has none of.
            (b"color", false) => {
                let Some(rule) = drafts.last_mut().filter(|rule| !rule.points.is_empty()) else { continue };
                let color: Option<Color> = read_first(tag.as_bytes());
                let (red, green, blue) = hex_to_rgb(&colors.or(color.as_ref(), WINDOW)).unwrap_or_default();
                rule.colors.push([red, green, blue].map(|channel| channel as u8));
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
                let (first, read) = (format!("{}{row}", col_letters(col)), |formula: &str| Formula::read(formula, own, (row, col), sheets));
                for draft in drafts.drain(..) {
                    let attribute = |name| attr_val(draft.tag, name);
                    let mut has_parts = |parts: usize| {
                        let left = parts_left.checked_sub(parts);
                        parts_left = left.unwrap_or(parts_left);
                        left.is_some()
                    };
                    let rule = match attribute("type") {
                        Some("dataBar" | "iconSet") => continue,
                        Some("colorScale") => {
                            // Declared: one without a colour for each of its two or three points
                            // shows nothing and harms nothing, as other rules that lack something.
                            let Some(mut scale) = Scale::read(&draft.points, draft.colors, (row, col), read) else { continue };
                            let fits = !scale.needs_spread() || are_all && room.take(*size, scale.needs_order());
                            if !(has_parts(scale.len()) && fits) {
                                scale.forget();
                            }
                            Rule { asks: Some(Asks::Scale(scale)), stops: false, dxf: Rc::new(Dxf::of_scale()) }
                        }
                        _ => {
                            let formula = draft.asks(&first, |formula| read(formula).is_some()).and_then(|formula| read(&formula));
                            let named = || formats.dxfs.get(attribute("dxfId")?.parse::<usize>().ok()?).cloned();
                            Rule {
                                asks: formula.filter(|formula| has_parts(formula.len())).map(Asks::Formula),
                                stops: attr_bool_on(draft.tag, "stopIfTrue"),
                                dxf: draft.dxf.map(Rc::new).or_else(named).unwrap_or_default(),
                            }
                        }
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
    let mut pairs = 0;
    let fits = |(_, block, _): &&(i32, usize, Rule)| {
        pairs += blocks[*block].len();
        pairs <= MOST_AREAS
    };
    found.truncate(found.iter().take_while(fits).count());
    let areas = (0..).zip(&found).flat_map(|(place, (_, block, _))| blocks[*block].iter().map(move |area| (*area, place)));
    let areas = areas.collect();
    index.rules = Rc::new(Rules { sheet: own, list: found.into_iter().map(|(.., rule)| rule).collect(), areas });
}
