//! How high each row of a sheet is. The grid and paper share the list, so that
//! they agree.

use crate::engine::units::pt_to_px;

/// The height in points that the file gives a row (§18.3.1.73): none at all where
/// it is hidden, else `@ht`.
pub(crate) fn given(hidden: bool, ht_pt: Option<f64>) -> Option<f64> {
    if hidden { Some(0.0) } else { ht_pt }
}

/// The heights of the rows of a sheet in pixels.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowHeights {
    /// The height of all rows that `own` does not have.
    pub(crate) default_px: f64,
    /// The rows with a height of their own, in order, each once.
    own: Vec<(u32, f64)>,
    /// How high the first so many of `own` are together.
    sums: Vec<f64>,
}

impl RowHeights {
    /// The rows that are not as high as the default, with their heights in points,
    /// as they come in the file. Of a row that is there twice the last one counts.
    pub(crate) fn new(default_pt: f64, own: impl Iterator<Item = (u32, f64)>) -> Self {
        let mut own: Vec<_> = own.map(|(row, height)| (row, pt_to_px(height))).collect();
        own.sort_by_key(|&(row, _)| row);
        own.dedup_by(|later, kept| {
            let same = later.0 == kept.0;
            if same {
                *kept = *later;
            }
            same
        });
        let mut sums = Vec::with_capacity(own.len() + 1);
        let mut sum = 0.0;
        sums.push(sum);
        for &(_, height) in &own {
            sum += height;
            sums.push(sum);
        }
        RowHeights { default_px: pt_to_px(default_pt), own, sums }
    }

    /// How many of the rows with a height of their own come before `row`.
    fn own_before(&self, row: u32) -> usize {
        self.own.partition_point(|&(own, _)| own < row)
    }

    /// The height of `row`.
    pub(crate) fn of(&self, row: u32) -> f64 {
        self.from(row).next().unwrap_or(self.default_px)
    }

    /// The heights of `row` and of those after it.
    pub(crate) fn from(&self, row: u32) -> impl Iterator<Item = f64> + '_ {
        let mut own = self.own[self.own_before(row)..].iter().peekable();
        (row..).map(move |row| own.next_if(|own| own.0 == row).map_or(self.default_px, |own| own.1))
    }

    /// The height of the rows from `r0` up to, not with, `r1` together, without a
    /// look at each of them.
    pub(crate) fn between(&self, r0: u32, r1: u32) -> f64 {
        let (lo, hi) = (self.own_before(r0), self.own_before(r1));
        let others = (r1 - r0) as f64 - (hi - lo) as f64;
        others * self.default_px + (self.sums[hi] - self.sums[lo])
    }

    /// The row that `y` is in, as pixels below the top of row `first`, and no
    /// further on than `last`. A row begins at its top edge.
    pub(crate) fn row_at(&self, y: f64, first: u32, last: u32) -> u32 {
        if y <= 0.0 || self.default_px <= 0.0 {
            return first;
        }
        // The last row with a height of its own that begins at or above `y`.
        let own = &self.own[self.own_before(first)..self.own_before(last + 1)];
        let after = own.partition_point(|&(row, _)| self.between(first, row) <= y);
        let row = match own[..after].last() {
            None => first + (y / self.default_px).floor() as u32,
            Some(&(row, height)) => {
                let below = y - self.between(first, row) - height;
                if below < 0.0 { row } else { row + 1 + (below / self.default_px).floor() as u32 }
            }
        };
        row.min(last)
    }
}
