//! What there is in all cells of the areas of a rule: the least and the greatest number, or all
//! of them in their order, or what each cell holds, to see what is there twice.
//!
//! One pass over the rows of a sheet gathers that for all rules that ask for it, from the
//! values that the cells show ([`row_values`]). A cell in two areas of a rule counts once.
//! Those of hidden rows and those that a merged region covers count as well, as the file has
//! them. Texts, truth values and errors are no numbers.

use super::index::{RowEntry, SheetIndex};
use super::merges::{by_first_row, AreaOf, MergeRegion};
use super::model::{row_values, CellValue};
use super::text::CellString;
use super::twice::{place, Keys, Twice};

/// How many numbers the pass over a sheet looks at, one again for each rule that has it in its
/// areas, and how many it keeps to put them in order, where a cell that is kept by what it holds
/// counts as two. Each takes a tenth of a second or two besides reading the rows, and the second
/// 64 MB. Declared: what the later rules of the file ask for is not known. It goes by the rows
/// and the cells that there can be, before any is read, so that it does not hang on what was
/// seen first.
const MOST_LOOKED_AT: u64 = 1 << 26;
const MOST_KEPT: u64 = 1 << 23;

/// What the pass finds out for a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Keeps {
    /// Nothing, as the rule does not go by the cells of its areas.
    Nothing,
    /// The least and the greatest number.
    Ends,
    /// All numbers in their order, and the ends as well.
    Numbers,
    /// Which cells hold the same.
    Cells,
    /// Nothing, as the areas are past a limit. What the rule asks for is not known.
    TooMuch,
}

/// The bytes of the shortest cell with a number.
const LEAST_CELL: u64 = "<c><v>0</v></c>".len() as u64;

/// How many rows and how many cells of a sheet can be in some areas.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Size {
    rows: u64,
    cells: u64,
}

impl Size {
    pub(super) fn of(index: &SheetIndex, areas: &[MergeRegion]) -> Self {
        areas.iter().fold(Size::default(), |size, area| {
            let (first, end) = index.entry_range(area.min_row, area.max_row);
            let [Some(top), Some(bottom)] = [index.rows[first..end].first(), index.rows[first..end].last()] else { return size };
            let last = index.content_bounds.map_or(0, |(.., last)| last).min(area.max_col);
            let rows = (end - first) as u64;
            let written = u64::from(bottom.byte_end.saturating_sub(top.byte_off)) / LEAST_CELL;
            let cells = written.min(rows * u64::from((last + 1).saturating_sub(area.min_col)));
            Size { rows: size.rows + rows, cells: size.cells + cells }
        })
    }
}

/// What the rules of a sheet may still ask of the pass, [`MOST_LOOKED_AT`] and [`MOST_KEPT`].
pub(super) struct Room {
    looked_at: u64,
    kept: u64,
}

impl Room {
    pub(super) fn new() -> Self {
        Room { looked_at: MOST_LOOKED_AT, kept: MOST_KEPT }
    }

    /// Whether there is enough for areas of this size, which it takes then.
    pub(super) fn take(&mut self, size: Size, keeps: Keeps) -> bool {
        let kept = match keeps {
            Keeps::Numbers => size.cells,
            Keeps::Cells => 2 * size.cells,
            _ => 0,
        };
        let left = self.looked_at.checked_sub(size.rows + size.cells).zip(self.kept.checked_sub(kept));
        if let Some((looked_at, kept)) = left {
            *self = Room { looked_at, kept };
        }
        left.is_some()
    }
}

/// What is in the areas of a rule.
#[derive(Debug)]
pub(super) struct Spread {
    /// The least and the greatest, if there are any.
    ends: Option<(f64, f64)>,
    /// All of them if they are kept, in order after the pass.
    numbers: Option<Vec<f64>>,
    /// All cells that hold something if they are kept, each by what that is ([`Keys`]) and its
    /// [`place`].
    cells: Option<Vec<(u64, u64)>>,
    /// Whether there can be cells of which nothing is known: a formula without a result in the
    /// file, or all of them.
    lacks_one: bool,
}

impl Spread {
    /// Nothing yet.
    pub(super) fn new(keeps: Keeps) -> Self {
        Spread {
            ends: None,
            numbers: (keeps == Keeps::Numbers).then(Vec::new),
            cells: (keeps == Keeps::Cells).then(Vec::new),
            lacks_one: keeps == Keeps::TooMuch,
        }
    }

    /// Adds a cell that holds `value`. `cell` is asked for what [`Self::cells`] has of it.
    fn add(&mut self, value: &CellValue, cell: impl FnOnce() -> (u64, u64)) {
        if let Some(cells) = self.cells.as_mut().filter(|_| *value != CellValue::Unknown) {
            cells.push(cell());
        }
        match value {
            CellValue::Number(number) if number.is_finite() => {
                let (least, most) = self.ends.unwrap_or((*number, *number));
                self.ends = Some((least.min(*number), most.max(*number)));
                self.numbers.iter_mut().for_each(|numbers| numbers.push(*number));
            }
            CellValue::Unknown => self.lacks_one = true,
            _ => {}
        }
    }

    /// The least and the greatest number, if they are known.
    pub(super) fn ends(&self) -> Option<(f64, f64)> {
        self.ends.filter(|_| !self.lacks_one)
    }

    /// All numbers from the least to the greatest, if they are known.
    pub(super) fn numbers(&self) -> Option<&[f64]> {
        self.numbers.as_deref().filter(|_| !self.lacks_one)
    }

    /// The number that `percent` of them are below, between two of them if need be.
    ///
    /// Measured in Excel for Mac: the least is at 0 percent, the greatest at 100, and the
    /// others at equal steps between.
    pub(super) fn percentile(&self, percent: f64) -> Option<f64> {
        let numbers = self.numbers()?;
        let place = numbers.len().checked_sub(1)? as f64 * percent / 100.0;
        let [below, above] = [place.floor(), place.ceil()].map(|place| numbers.get(place as usize).copied());
        Some(below? + (above? - below?) * place.fract())
    }

    /// The cells that hold what another one does. They are no longer here after it.
    pub(super) fn twice(&mut self) -> Twice {
        Twice::among(self.cells.take().unwrap_or_default(), self.lacks_one)
    }
}

/// A row that is in some of the areas that a sheet is gone over for.
pub(super) struct RowOver<'a> {
    pub(super) row: &'a RowEntry,
    /// These areas, in the order of what they are of, and those of one from left to right.
    pub(super) areas: &'a [AreaOf],
    /// What its cells hold ([`row_values`]).
    pub(super) values: &'a [(u32, CellValue)],
}

/// Goes over the rows of a sheet once, and hands `take` each that is in some of the `areas`.
pub(super) fn over_rows(
    index: &SheetIndex,
    strings: &[CellString],
    date1904: bool,
    mut areas: Vec<AreaOf>,
    take: &mut dyn FnMut(RowOver),
) {
    by_first_row(&mut areas);
    let mut below = areas.into_iter().peekable();
    let mut open: Vec<AreaOf> = Vec::new();
    for row in &index.rows {
        open.retain(|(area, _)| area.max_row >= row.row);
        let before = open.len();
        while let Some(area) = below.next_if(|(area, _)| area.min_row <= row.row) {
            open.extend(Some(area).filter(|(area, _)| area.max_row >= row.row));
        }
        if open.len() > before {
            open.sort_by_key(|(area, of)| (*of, area.min_col));
        }
        if !open.is_empty() {
            let values = row_values(&index.xml[row.byte_off as usize..row.byte_end as usize], strings, date1904);
            take(RowOver { row, areas: &open, values: &values });
        }
    }
}

/// Finds what there is in the `areas`, each of the rule that has its [`Spread`] at that place in
/// `spreads`.
pub(super) fn gather(index: &SheetIndex, strings: &[CellString], date1904: bool, areas: Vec<AreaOf>, spreads: &mut [Spread]) {
    // The keys of what the cells of the row hold, each once a rule has asked for it.
    let (mut keys, mut known) = (Keys::default(), Vec::new());
    over_rows(index, strings, date1904, areas, &mut |RowOver { row, areas, values }| {
        known.clear();
        known.resize(values.len(), None);
        // The rule before, and the last column that has counted for it.
        let mut counted = (0, 0);
        for &(area, rule) in areas {
            let last = if counted.0 == rule { counted.1 } else { 0 };
            let first = values.partition_point(|(col, _)| *col < area.min_col.max(last + 1));
            let cells = values[first..].iter().zip(&mut known[first..]).take_while(|((col, _), _)| *col <= area.max_col);
            for ((col, value), key) in cells {
                spreads[usize::from(rule)].add(value, || (*key.get_or_insert_with(|| keys.of(value)), place((row.row, *col))));
            }
            counted = (rule, area.max_col.max(last));
        }
    });
    spreads.iter_mut().filter_map(|spread| spread.numbers.as_mut()).for_each(|numbers| numbers.sort_by(f64::total_cmp));
}
