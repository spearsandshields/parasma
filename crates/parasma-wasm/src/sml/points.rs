//! The points that colour scales and data bars go by (§18.3.1.11): what the file says of them,
//! and the numbers that they are at in the cells of a sheet.

use std::rc::Rc;

use super::formula::{Cells, Formula};
use super::model::CellValue;
use super::spread::{Keeps, Spread};

/// The numbers that the points of a rule are at, from the least to the greatest, or that its
/// limit is between ([`super::limit::Limit::ends`]). If they cannot be said, what stands in the
/// way: an error or [`CellValue::Unknown`].
pub(crate) type Points = Result<Vec<f64>, CellValue>;

/// Those of all rules of a sheet that have points, each at the place of its rule.
pub(crate) type SheetPoints = Rc<[Option<Points>]>;

/// How far `number` is on the way from the number `from` to another, `to`, that is no less: 0 up
/// to the first and 1 from the second on, also if both are the same.
pub(super) fn way(from: f64, to: f64, number: f64) -> f64 {
    if number >= to {
        1.0
    } else if number <= from {
        0.0
    } else {
        // Of halves, as the two can be so far apart that no number says how far.
        (number / 2.0 - from / 2.0) / (to / 2.0 - from / 2.0)
    }
}

/// What a point stands at (§18.3.1.11): the least number, the greatest, one that is given, or
/// so many percent of the way between the two or of all numbers.
#[derive(Debug, PartialEq)]
enum Point {
    Least,
    Most,
    /// The least number, or 0 if that is less, and the greatest, or 0 if that is greater.
    LeastOrZero,
    MostOrZero,
    At(Formula),
    Percent(Formula),
    Percentile(Formula),
}

impl Point {
    /// One of the type `kind` (§18.18.13), or of the two that Excel 2010 added for bars. `read`
    /// reads its value, whatever the type, as a formula: Excel writes `$A$1` for a `num` as
    /// well. `None` if it is not known.
    fn read(kind: &str, value: &str, read: impl Fn(&str) -> Option<Formula>) -> Option<Self> {
        Some(match kind {
            "min" => Point::Least,
            "max" => Point::Most,
            "autoMin" => Point::LeastOrZero,
            "autoMax" => Point::MostOrZero,
            "num" | "formula" => Point::At(read(value)?),
            "percent" => Point::Percent(read(value)?),
            "percentile" => Point::Percentile(read(value)?),
            _ => return None,
        })
    }

    fn formula(&self) -> Option<&Formula> {
        match self {
            Point::Least | Point::Most | Point::LeastOrZero | Point::MostOrZero => None,
            Point::At(formula) | Point::Percent(formula) | Point::Percentile(formula) => Some(formula),
        }
    }

    /// The number that it is at. `first` is the cell that its formula is written for.
    fn number(&self, first: (u32, u32), spread: &Spread, cells: &dyn Cells) -> Result<f64, CellValue> {
        let number = self.formula().map_or(Ok(0.0), |formula| formula.number(first, cells))?;
        let percent = Some(number).filter(|number| (0.0..=100.0).contains(number));
        match self {
            Point::Least => spread.ends().map(|(least, _)| least),
            Point::Most => spread.ends().map(|(_, most)| most),
            Point::LeastOrZero => spread.ends().map(|(least, _)| least.min(0.0)),
            Point::MostOrZero => spread.ends().map(|(_, most)| most.max(0.0)),
            Point::At(_) => Some(number),
            Point::Percent(_) => percent.zip(spread.ends()).map(|(percent, (least, most))| least + (most - least) * percent / 100.0),
            Point::Percentile(_) => percent.and_then(|percent| spread.percentile(percent)),
        }
        .filter(|number: &f64| number.is_finite())
        .ok_or(CellValue::Unknown)
    }
}

/// The points of a rule as the file has them.
#[derive(Debug, PartialEq)]
pub(super) struct Marks {
    /// `None` if one of them is not known.
    points: Option<Vec<Point>>,
    /// The first cell of the box around all areas of the rule.
    first: (u32, u32),
}

impl Marks {
    /// Those in `points`, each a type and a value.
    pub(super) fn read(points: &[(&str, String)], first: (u32, u32), read: impl Fn(&str) -> Option<Formula>) -> Self {
        Marks { points: points.iter().map(|(kind, value)| Point::read(kind, value, &read)).collect(), first }
    }

    /// Whether all of them could be read.
    pub(super) fn are_read(&self) -> bool {
        self.points.is_some()
    }

    /// How many values and operations their formulas have.
    pub(super) fn len(&self) -> usize {
        self.points.iter().flatten().filter_map(Point::formula).map(Formula::len).sum()
    }

    /// What they go by of the cells in the areas.
    pub(super) fn keeps(&self) -> Keeps {
        let each = self.points.iter().flatten().map(|point| match point {
            Point::At(_) => Keeps::Nothing,
            Point::Percentile(_) => Keeps::Numbers,
            _ => Keeps::Ends,
        });
        each.max().unwrap_or(Keeps::Nothing)
    }

    /// Makes them ones that are not known.
    pub(super) fn forget(&mut self) {
        self.points = None;
    }

    /// Where they are.
    ///
    /// Measured in Excel for Mac: two points of a scale in the wrong order are taken in the
    /// right one, and the colours stay as they are. Declared, not measured: so are three, and
    /// those of a bar, and a relative reference in a point is read for the first cell of the
    /// areas.
    pub(super) fn numbers(&self, spread: &Spread, cells: &dyn Cells) -> Points {
        let points = self.points.as_ref().ok_or(CellValue::Unknown)?;
        let mut numbers = points.iter().map(|point| point.number(self.first, spread, cells)).collect::<Result<Vec<_>, _>>()?;
        numbers.sort_by(f64::total_cmp);
        Ok(numbers)
    }
}
