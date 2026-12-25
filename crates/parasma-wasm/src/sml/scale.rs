//! Colour scales (§18.3.1.16): the ground of a cell by where its number stands between two or
//! three points.

use std::rc::Rc;

use super::formula::{Cells, Formula};
use super::model::CellValue;
use super::spread::Spread;

/// The numbers that the points of a scale stand at, from the least to the greatest. If they
/// cannot be said, what stands in the way: an error or [`CellValue::Unknown`].
pub(crate) type Points = Result<Vec<f64>, CellValue>;

/// Those of all scales of a sheet, each at the place of its rule.
pub(crate) type SheetPoints = Rc<[Option<Points>]>;

/// What a point stands at (§18.3.1.11): the least number, the greatest, one that is given, or
/// so many percent of the way between the two or of all numbers.
#[derive(Debug, PartialEq)]
enum Point {
    Least,
    Most,
    At(Formula),
    Percent(Formula),
    Percentile(Formula),
}

impl Point {
    /// One of the type `kind` (§18.18.13), whose value `read` reads, whatever the type, as a
    /// formula: Excel writes `$A$1` for a `num` as well. `None` if it is not known.
    fn read(kind: &str, value: &str, read: impl Fn(&str) -> Option<Formula>) -> Option<Self> {
        Some(match kind {
            "min" => Point::Least,
            "max" => Point::Most,
            "num" | "formula" => Point::At(read(value)?),
            "percent" => Point::Percent(read(value)?),
            "percentile" => Point::Percentile(read(value)?),
            _ => return None,
        })
    }

    fn formula(&self) -> Option<&Formula> {
        match self {
            Point::Least | Point::Most => None,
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
            Point::At(_) => Some(number),
            Point::Percent(_) => percent.zip(spread.ends()).map(|(percent, (least, most))| least + (most - least) * percent / 100.0),
            Point::Percentile(_) => percent.and_then(|percent| spread.percentile(percent)),
        }
        .ok_or(CellValue::Unknown)
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Scale {
    /// `None` if one of them is not known.
    points: Option<Vec<Point>>,
    /// One for each point, in red, green and blue.
    colors: Vec<[u8; 3]>,
    /// The first cell of the box around all areas of the rule.
    first: (u32, u32),
}

impl Scale {
    /// The scale with `points`, each a type and a value, and `colors`. The first point goes with
    /// the first colour and so on (§18.3.1.11). `None` if there are not two or three of both.
    pub(super) fn read(points: &[(&str, String)], colors: Vec<[u8; 3]>, first: (u32, u32), read: impl Fn(&str) -> Option<Formula>) -> Option<Self> {
        let points = Some(points).filter(|points| (2..=3).contains(&points.len()) && points.len() == colors.len())?;
        let points = points.iter().map(|(kind, value)| Point::read(kind, value, &read)).collect();
        Some(Scale { points, colors, first })
    }

    /// How many values and operations its formulas have.
    pub(super) fn len(&self) -> usize {
        self.points.iter().flatten().filter_map(Point::formula).map(Formula::len).sum()
    }

    /// Whether a point goes by the numbers of the areas.
    pub(super) fn needs_spread(&self) -> bool {
        self.points.iter().flatten().any(|point| !matches!(point, Point::At(_)))
    }

    /// Whether one goes by the place of a number among all of them ([`Spread::new`]).
    pub(super) fn needs_order(&self) -> bool {
        self.points.iter().flatten().any(|point| matches!(point, Point::Percentile(_)))
    }

    /// Makes it one that is not known.
    pub(super) fn forget(&mut self) {
        self.points = None;
    }

    /// Where its points are.
    ///
    /// Measured in Excel for Mac: two points in the wrong order are taken in the right one, and
    /// the colours stay as they are. Declared, not measured: so are three, and a relative
    /// reference in a point is read for the first cell of the areas.
    pub(super) fn points(&self, spread: &Spread, cells: &dyn Cells) -> Points {
        let points = self.points.as_ref().ok_or(CellValue::Unknown)?;
        let mut numbers = points.iter().map(|point| point.number(self.first, spread, cells)).collect::<Result<Vec<_>, _>>()?;
        numbers.sort_by(f64::total_cmp);
        Ok(numbers)
    }

    /// The colour of `number`, if the points are at `points`.
    ///
    /// Measured in Excel for Mac: it goes in a straight line from colour to colour in each
    /// channel, and what is left over of a step is cut off. Below the first point it is the
    /// first colour. From the last one on it is the last, also if all points are at one number.
    pub(super) fn color(&self, points: &[f64], number: f64) -> [u8; 3] {
        let passed = points.partition_point(|point| *point <= number);
        let [before, after] = [passed.saturating_sub(1), passed].map(|place| place.min(points.len() - 1));
        let way = if before == after { 0.0 } else { (number - points[before]) / (points[after] - points[before]) };
        std::array::from_fn(|channel| {
            let [from, to] = [before, after].map(|place| i32::from(self.colors[place][channel]));
            (from + (f64::from(to - from) * way) as i32) as u8
        })
    }
}
