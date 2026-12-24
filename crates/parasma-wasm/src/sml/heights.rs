//! How high each row of a sheet is: as the file says, or as its text needs. The
//! grid and paper share the list, so that they agree.

use std::iter::Peekable;
use std::num::NonZeroU32;
use std::rc::Rc;

use crate::engine::fonts::{resolve_font_with_fallbacks, FaceCache, FontCache};
use crate::engine::units::pt_to_px;

use super::format::CellFormats;
use super::index::{attr_bool_on, attr_val, SheetIndex};
use super::model::{
    col_hidden, sort_from_top, wrapped_text, CellText, ColRun, MergeRegion, MAX_ADDRESSABLE_ROW,
};
use super::wrap::{count_lines, room, Ruler};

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
    /// Those that the file gives the rows of a sheet.
    #[cfg(test)]
    pub(crate) fn given(index: &SheetIndex) -> Self {
        Self::new(index.default_row_height_pt, index.given_heights())
    }

    /// The rows that are not as high as the default, with their heights in points,
    /// as they come in the file. Of a row that is there twice the last one counts,
    /// and one below the last row of a sheet does not.
    pub(crate) fn new(default_pt: f64, own: impl Iterator<Item = (u32, f64)>) -> Self {
        let own = own.filter(|&(row, _)| row <= MAX_ADDRESSABLE_ROW);
        let mut own: Vec<_> = own.map(|(row, height)| (row, pt_to_px(height))).collect();
        // Most sheets have their rows in order.
        if !own.is_sorted_by(|a, b| a.0 < b.0) {
            let last = own.iter().map(|&(row, _)| row).max();
            let mut heights = vec![None; last.map_or(0, |last| last as usize + 1)];
            for (row, height) in own {
                heights[row as usize] = Some(height);
            }
            own = (0..).zip(heights).filter_map(|(row, height)| Some((row, height?))).collect();
        }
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

/// A cell, or a row by itself, that can make its row higher than the default.
#[derive(Debug, Clone, Copy)]
pub(super) struct Raiser {
    row: u32,
    /// The byte of the sheet where the cell begins, if the lines of its text count.
    /// Else one line does.
    wraps_at: Option<NonZeroU32>,
    col: u16,
    /// Its place in the workbook's formats.
    format: u16,
}

/// Collects the [`Raiser`]s of a sheet from the tags of its rows and cells in the
/// order of the file. So a sheet is read once, and nothing is asked of the cells
/// of one that has none.
///
/// Those that do not count are left out:
/// - cells in a row with a height in the file, or in a hidden column,
/// - cells that are merged over several rows.
///
/// Of a cell that is merged within its row only the font counts.
pub(super) struct Raisers<'a> {
    pub(super) found: Vec<Raiser>,
    formats: &'a CellFormats,
    columns: &'a [ColRun],
    regions: Regions<'a>,
    /// The row, and whether it asks for its height.
    row: (u32, bool),
}

impl<'a> Raisers<'a> {
    pub(super) fn new(formats: &'a CellFormats, columns: &'a [ColRun], merges: &'a [MergeRegion]) -> Self {
        Raisers { found: Vec::new(), formats, columns, regions: Regions::new(merges), row: (0, false) }
    }

    /// The row number `row` begins with the tag `tag`.
    pub(super) fn row(&mut self, row: u32, asks: bool, tag: &str) {
        self.row = (row, asks);
        if asks && attr_bool_on(tag, "customFormat") {
            self.add_line(self.format(tag));
        }
    }

    fn format(&self, tag: &str) -> u16 {
        self.formats.place(attr_val(tag, "s").and_then(|s| s.parse().ok()))
    }

    /// A cell of the row in column `col` begins with the tag `tag` at the byte `at`.
    pub(super) fn cell(&mut self, col: u32, tag: &str, at: usize) {
        let format = self.format(tag);
        if !self.row.1 || !self.formats.can_raise(format) || col_hidden(self.columns, col) {
            return;
        }
        let region = self.regions.over(self.row.0, col);
        if region.is_some_and(|region| region.min_row < region.max_row) {
            return;
        }
        if !self.formats.get(format).wrap || region.is_some() || tag.ends_with("/>") {
            return self.add_line(format);
        }
        let wraps_at = NonZeroU32::new(at as u32);
        self.found.push(Raiser { row: self.row.0, wraps_at, col: col as u16, format });
    }

    /// One line in the font of `format`. Of several in a family the largest is
    /// enough.
    fn add_line(&mut self, format: u16) {
        if !self.formats.is_large(format) {
            return;
        }
        let raiser = Raiser { row: self.row.0, wraps_at: None, col: 0, format };
        if let Some(last) = self.found.last_mut().filter(|last| last.row == raiser.row && last.wraps_at.is_none()) {
            let [before, face] = [last.format, format].map(|format| &self.formats.get(format).font.face);
            if last.format == format || before.family == face.family {
                if before.size_pt < face.size_pt {
                    *last = raiser;
                }
                return;
            }
        }
        self.found.push(raiser);
    }
}

/// Finds the merged region over a cell, for one row after the other from the top.
struct Regions<'a> {
    /// Those that begin further down.
    below: Peekable<std::vec::IntoIter<&'a MergeRegion>>,
    /// The others from left to right, one for a first column, but those that are
    /// known to have ended.
    open: Vec<&'a MergeRegion>,
}

impl<'a> Regions<'a> {
    fn new(merges: &'a [MergeRegion]) -> Self {
        // One cell alone is not merged with any.
        let mut below: Vec<_> = merges.iter().filter(|m| (m.min_row, m.min_col) != (m.max_row, m.max_col)).collect();
        sort_from_top(&mut below);
        Regions { below: below.into_iter().peekable(), open: Vec::new() }
    }

    fn over(&mut self, row: u32, col: u32) -> Option<&'a MergeRegion> {
        while let Some(region) = self.below.next_if(|m| m.min_row <= row) {
            match self.open.binary_search_by_key(&region.min_col, |m| m.min_col) {
                Ok(at) => self.open[at] = region,
                Err(at) => self.open.insert(at, region),
            }
        }
        loop {
            let at = self.open.partition_point(|m| m.min_col <= col).checked_sub(1)?;
            if self.open[at].max_row >= row {
                return Some(self.open[at]).filter(|m| m.contains(row, col));
            }
            self.open.remove(at);
        }
    }
}

/// The most pixels of a row: 409.5 points, as high as Excel makes one.
const HIGHEST_PX: f64 = 546.0;

/// The pixels of a row of one line, `line` pixels high in its font. Excel leaves
/// about two more and makes the row whole pixels high: that gives 37 of the 44
/// heights that it wrote for different fonts and sizes in public files, to a pixel.
pub(super) fn one_line_px(line: f64) -> f64 {
    (line + 2.0).round()
}

/// The heights of the rows of a sheet, whose digits are `mdw` pixels wide.
///
/// A row that the file gives no height is as high as the highest of its cells
/// needs, and not less than the default. By the standard it has the default
/// height (§18.3.1.81), so this deviates from it, with a reason: Excel fits such
/// rows when it opens a file, and programs that write one rely on it.
///
/// A cell needs so many rows of one line as its text takes lines. One line counts
/// only in a font larger than that of the Normal style, so that no row moves
/// because another font stands in for that. [`Raisers`] says which cells count.
///
/// What Excel wrote in public files agrees with all that. Declared, not measured:
/// that the row's own format counts like an empty cell, that the format of a
/// column does not count, and that turned text counts as the level one it is
/// drawn as.
///
/// `time` is how many bytes of wrapped text there is time to read ([`count_lines`]).
pub(super) fn row_heights(
    index: &SheetIndex,
    mdw: f64,
    strings: &[Rc<str>],
    formats: &CellFormats,
    fonts: &FontCache,
    mut time: usize,
) -> RowHeights {
    let faces = FaceCache::new();
    let mut looks: Vec<Option<(Ruler, f64)>> = Vec::new();
    let mut counted = Counted::default();
    // A cell ends before the next one begins, also if nothing closes it.
    let mut ends = index.raisers.iter().filter_map(|raiser| raiser.wraps_at).skip(1);
    let mut fitted: Vec<(u32, f64)> = Vec::new();
    for raiser in &index.raisers {
        let place = usize::from(raiser.format);
        let format = formats.get(raiser.format);
        if looks.len() <= place {
            looks.resize_with(place + 1, || None);
        }
        let (ruler, line) = &*looks[place].get_or_insert_with(|| {
            let family = resolve_font_with_fallbacks(&format.font.face.family, fonts);
            let ruler = Ruler::new(&format.font, &family, fonts, &faces);
            let (above, below) = ruler.line();
            (ruler, one_line_px(above + below))
        });
        let text = raiser.wraps_at.and_then(|at| {
            let end = ends.next().map_or(index.sheet_data.end, |end| end.get() as usize);
            wrapped_text(&index.xml[at.get() as usize..end], strings, format.num_fmt.as_ref())
        });
        let lines = text.map_or(1, |text| {
            let room = room(index.col_px(raiser.col.into(), mdw));
            let most = (HIGHEST_PX / line).ceil() as usize;
            counted.or_count(&text, (ruler.font_id(), ruler.font_pt, room), || {
                count_lines(&text.get(), room, ruler, most, &mut time)
            })
        });
        let need = (lines as f64 * line).min(HIGHEST_PX) * 0.75;
        if (lines > 1 || formats.is_large(raiser.format)) && need > index.default_row_height_pt {
            match fitted.last_mut() {
                Some((row, highest)) if *row == raiser.row => *highest = highest.max(need),
                _ => fitted.push((raiser.row, need)),
            }
        }
    }
    // Of a row that is there twice the height in the file counts.
    RowHeights::new(index.default_row_height_pt, fitted.into_iter().chain(index.given_heights()))
}

/// How many lines the shared strings had that were counted last.
#[derive(Default)]
struct Counted(Vec<Option<(Counting, usize)>>);

/// Where a string is in memory, the font and its size, and the room.
type Counting = (usize, usize, f64, f64);

impl Counted {
    /// The lines of `text`, from `count` if they are not known. One that only its
    /// cell has is counted each time.
    fn or_count(&mut self, text: &CellText, (font, size, room): (usize, f64, f64), count: impl FnOnce() -> usize) -> usize {
        let CellText::Plain(text) = text else { return count() };
        if Rc::strong_count(text) == 1 {
            return count();
        }
        const PLACE_BITS: u32 = 15;
        self.0.resize(1 << PLACE_BITS, None);
        let key: Counting = (text.as_ptr() as usize, font, size, room);
        // Each multiplication spreads what came before over the upper bits.
        let mix = [key.0 as u64, font as u64, size.to_bits(), room.to_bits()]
            .into_iter()
            .fold(0u64, |mix, part| (mix.rotate_left(29) ^ part).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let place = (mix >> (64 - PLACE_BITS)) as usize;
        // With two places for each, few push each other out by turns.
        let places = [place, place ^ 1];
        if let Some((_, lines)) = places.iter().filter_map(|&place| self.0[place]).find(|(known, _)| *known == key) {
            return lines;
        }
        let lines = count();
        let place = places.into_iter().find(|&place| self.0[place].is_none()).unwrap_or(place);
        self.0[place] = Some((key, lines));
        lines
    }
}
