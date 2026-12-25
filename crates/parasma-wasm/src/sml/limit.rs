//! The rules for the first so many numbers of a range, from either end, and for those on one
//! side of their average (§18.18.12, `top10` and `aboveAverage`).

use super::index::{attr_bool_on, attr_val};
use super::model::CellValue;
use super::points::Points;
use super::spread::Spread;

/// How far a number can be off by its last digits, in parts of its size. A file has 17 of them
/// at most, and Excel goes by 15.
const LAST_DIGITS: f64 = 1e-15;

#[derive(Debug, PartialEq)]
enum At {
    /// The last one of so many numbers, or of so many percent of all.
    Rank { rank: u32, is_percent: bool },
    /// So many standard deviations from the average.
    Average { deviations: i32 },
}

/// The limit that the numbers of such a rule lie on one side of.
#[derive(Debug, PartialEq)]
pub(super) struct Limit {
    at: At,
    is_above: bool,
    /// Whether a number at the limit meets the rule as well.
    or_at: bool,
}

impl Limit {
    /// The one that `tag` asks for, a `<cfRule>` of one of the two types (§18.3.1.10).
    ///
    /// Declared, not measured in Excel: without a `@rank`, or with 0, there is none, and the
    /// rule shows nothing and harms nothing. "Or equal" goes by the limit, also where that is
    /// some deviations from the average.
    pub(super) fn read(tag: &str) -> Option<Self> {
        let is_on = |name| attr_bool_on(tag, name);
        Some(if attr_val(tag, "type") == Some("top10") {
            let rank = attr_val(tag, "rank")?.parse().ok().filter(|rank| *rank > 0)?;
            Limit { at: At::Rank { rank, is_percent: is_on("percent") }, is_above: !is_on("bottom"), or_at: true }
        } else {
            let deviations = attr_val(tag, "stdDev").and_then(|number| number.parse().ok()).unwrap_or(0);
            let is_above = attr_val(tag, "aboveAverage").is_none() || is_on("aboveAverage");
            Limit { at: At::Average { deviations }, is_above, or_at: is_on("equalAverage") }
        })
    }

    /// The least and the greatest number that are at the limit.
    ///
    /// Measured in Excel for Mac: as many percent come to a whole number of places, cut off,
    /// but to one at least. All numbers with the last place are for the rule. If there are more
    /// places than numbers, so are all of them. Only numbers count. The deviation is that of
    /// all of them, not of a sample (it divides by their count).
    ///
    /// Declared, not measured: the two are a little apart. So a number that is the average is
    /// at the limit whichever way the last digits of the sum went, and numbers that differ in
    /// no more than these share a rank.
    pub(super) fn ends(&self, spread: &Spread) -> Points {
        let numbers = spread.numbers().filter(|numbers| !numbers.is_empty()).ok_or(CellValue::Unknown)?;
        let (limit, off) = match self.at {
            At::Rank { rank, is_percent } => {
                let count = numbers.len() as u64;
                let places = if is_percent { (count * u64::from(rank) / 100).max(1) } else { u64::from(rank) }.min(count);
                let number = numbers[(if self.is_above { count - places } else { places - 1 }) as usize];
                (number, LAST_DIGITS * number.abs())
            }
            At::Average { deviations } => {
                let away = f64::from(deviations) * if self.is_above { 1.0 } else { -1.0 };
                let (average, deviation) = average(numbers);
                // How far the sum is off goes by the size of the numbers in it, which can be
                // far from 0 where their average is not.
                let size = mean(numbers, f64::abs);
                (average + away * deviation, LAST_DIGITS * size + LAST_DIGITS * away.abs() * deviation)
            }
        };
        Ok(vec![limit - off, limit + off])
    }

    /// Whether `number` meets the rule, if the limit has these [`Self::ends`].
    pub(super) fn holds(&self, ends: &[f64], number: f64) -> bool {
        match (self.is_above, self.or_at) {
            (true, true) => number >= ends[0],
            (true, false) => number > ends[1],
            (false, true) => number <= ends[1],
            (false, false) => number < ends[0],
        }
    }
}

/// The average of what `of` makes of the numbers. What an addition loses is added at the end,
/// as a million of them lose some digits. The parts are divided first, as the sum of large
/// numbers could be none.
fn mean(numbers: &[f64], of: impl Fn(f64) -> f64) -> f64 {
    let (mut sum, mut lost) = (0.0_f64, 0.0);
    for number in numbers {
        let part = of(*number) / numbers.len() as f64;
        let next = sum + part;
        lost += if sum.abs() >= part.abs() { sum - next + part } else { part - next + sum };
        sum = next;
    }
    sum + lost
}

/// The average of some numbers and their standard deviation from it.
fn average(numbers: &[f64]) -> (f64, f64) {
    let average = mean(numbers, |number| number);
    // Of halves, and in parts of the greatest one, as the others and their squares could be
    // too large for a number.
    let way = |number: f64| (number / 2.0 - average / 2.0).abs();
    let most = numbers.iter().copied().map(way).fold(0.0, f64::max);
    let deviation = if most > 0.0 { most * mean(numbers, |number| (way(number) / most).powi(2)).sqrt() * 2.0 } else { 0.0 };
    (average, deviation)
}
