//! How high each row of a sheet is: as the file says, or as its text needs. The
//! grid and paper share the list, so that they agree.

use std::cell::LazyCell;
use std::num::NonZeroU32;
use std::ops::Range;
use std::rc::Rc;

use crate::engine::fonts::{FaceCache, FontCache};
use crate::engine::units::pt_to_px;
use crate::repair::xml_scan::find_tag_end;

use super::format::CellFormats;
use super::index::{attr_bool_on, attr_val, SheetIndex};
use super::merges::{MergeRegion, Walk};
use super::fit::whole_of;
use super::model::{cell_text, col_hidden, CellText, CellValue, ColRun, HAlign, MAX_ADDRESSABLE_ROW};
use super::sign::Sign;
use super::table::Signs;
use super::text::CellString;
use super::turn::Turn;
use super::wrap::{extent, mix, room, Ends, Extent, Rulers, FONT_TIME};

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

    /// The rows that do not show, in order.
    pub(super) fn hidden(&self) -> impl Iterator<Item = u32> + '_ {
        self.own.iter().filter(|(_, height)| *height == 0.0).map(|&(row, _)| row)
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
    /// The byte of the sheet where the cell begins, if its text counts: one that wraps or
    /// is turned, or whose runs can need more room than its font. Else a line of its font does.
    text_at: Option<NonZeroU32>,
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
/// Of a cell that is merged within its row only the font counts, and not that of a run.
pub(super) struct Raisers<'a> {
    pub(super) found: Vec<Raiser>,
    formats: &'a CellFormats,
    /// Whether any of them can raise a row.
    by_format: bool,
    /// Those of the workbook, or none if the runs of none can raise a row.
    strings: &'a [CellString],
    columns: &'a [ColRun],
    regions: Walk,
    /// The row, and whether it asks for its height.
    row: (u32, bool),
    /// The column of the last cell and the byte where it begins, as long as its runs can count.
    cell: Option<(u32, usize)>,
}

impl<'a> Raisers<'a> {
    pub(super) fn new(formats: &'a CellFormats, strings: &'a [CellString], columns: &'a [ColRun], regions: Vec<MergeRegion>) -> Self {
        let by_format = formats.any_can_raise();
        Raisers { found: Vec::new(), formats, by_format, strings, columns, regions: Walk::new(regions), row: (0, false), cell: None }
    }

    /// The row number `row` begins with the tag `tag`.
    pub(super) fn row(&mut self, row: u32, asks: bool, tag: &str) {
        self.row = (row, asks);
        self.cell = None;
        if asks && self.by_format && attr_bool_on(tag, "customFormat") {
            self.add_line(self.format(tag));
        }
    }

    fn format(&self, tag: &str) -> u16 {
        self.formats.place(attr_val(tag, "s").and_then(|s| s.parse().ok()))
    }

    /// A cell of the row in column `col` begins with the tag `tag` at the byte `at`.
    pub(super) fn cell(&mut self, col: u32, tag: &str, at: usize) {
        self.cell = Some((col, at)).filter(|_| self.row.1);
        if !self.row.1 || !self.by_format {
            return;
        }
        let format = self.format(tag);
        if !self.formats.can_raise(format) || col_hidden(self.columns, col) {
            return;
        }
        let region = self.regions.over(self.row.0, col);
        if region.is_some_and(|region| region.min_row < region.max_row) {
            return;
        }
        let reads = self.formats.get(format).wrap || self.formats.get(format).turn.is_some();
        if !reads || region.is_some() || tag.ends_with("/>") {
            return self.add_line(format);
        }
        self.add_text(col, at, format);
    }

    /// The text of the cell in column `col` that begins at the byte `at` counts.
    fn add_text(&mut self, col: u32, at: usize, format: u16) {
        self.cell = None;
        self.found.push(Raiser { row: self.row.0, text_at: NonZeroU32::new(at as u32), col: col as u16, format });
    }

    /// A tag inside that cell, of the local name `name`, is at the bytes `tag` of `xml`: its value,
    /// which can name a string with runs, or what a run of its own says of its font.
    pub(super) fn inside(&mut self, name: &[u8], xml: &[u8], tag: Range<usize>) {
        let Some((col, at)) = self.cell else { return };
        let written = |bytes| std::str::from_utf8(bytes).unwrap_or("");
        let value = || attr_val(written(&xml[tag.clone()]), "val").unwrap_or("");
        let cell = || written(&xml[at..find_tag_end(&xml[at..]).map_or(at, |end| at + end + 1)]);
        let raises = match name {
            b"v" if !self.strings.is_empty() => {
                let place = xml[tag.end..].split(|&b| b == b'<').next().and_then(|place| written(place).parse::<usize>().ok());
                place.and_then(|place| self.strings.get(place)).is_some_and(CellString::raises) && attr_val(cell(), "t") == Some("s")
            }
            b"sz" => value().parse().is_ok_and(|size: f64| size > self.formats.normal.face.size_pt),
            b"vertAlign" => matches!(value(), "superscript" | "subscript"),
            _ => return,
        };
        if raises && !col_hidden(self.columns, col) && self.regions.over(self.row.0, col).is_none() {
            self.add_text(col, at, self.format(cell()));
        }
    }

    /// One line in the font of `format`. Of several in a family the largest is
    /// enough.
    fn add_line(&mut self, format: u16) {
        if !self.formats.is_large(format) {
            return;
        }
        let raiser = Raiser { row: self.row.0, text_at: None, col: 0, format };
        if let Some(last) = self.found.last_mut().filter(|last| last.row == raiser.row && last.text_at.is_none()) {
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
/// A cell needs so many rows of one line as its text takes lines, each as high as the
/// largest font in it. One line counts only in a font larger than that of the Normal
/// style, or with a raised or lowered part, so that no row moves because another font stands
/// in for that. [`Raisers`] says which cells count.
///
/// Measured in Excel for Mac: the font of a cell counts beside those of its runs, also if all of
/// its text is in smaller ones, and the larger font that a rule (§18.3.1.10) gives a cell does
/// not. Nor does that of a table's style, which is inferred from it.
///
/// What Excel wrote in public files agrees with all that. Declared, not measured:
/// that the row's own format counts like an empty cell, and that the format of a
/// column does not count.
///
/// Of a turned text its length counts, and of one with its letters below each other
/// their number, for a number or a truth value too ([`Turn::height`]).
///
/// The label of a pivot table has less room for its sign. Declared: a row is as high on paper,
/// where the signs do not show unless the file asks for it.
///
/// `time` is how many bytes of such text there is time to read ([`extent`]). After that a text
/// is taken to be in the font of its cell.
pub(super) fn row_heights(
    index: &SheetIndex,
    mdw: f64,
    strings: &[CellString],
    formats: &CellFormats,
    fonts: &FontCache,
    mut time: usize,
) -> RowHeights {
    let faces = FaceCache::new();
    let mut rulers = Rulers::new(fonts, &faces);
    let mut counted = Counted::default();
    // A cell ends before the next one begins, also if nothing closes it.
    let mut ends = index.raisers.iter().filter_map(|raiser| raiser.text_at).skip(1);
    let mut fitted: Vec<(u32, f64)> = Vec::new();
    let step = LazyCell::new(|| formats.indent_px(fonts, &faces));
    let mut signs = Signs::new(&index.tables);
    for raiser in &index.raisers {
        let format = formats.get(raiser.format);
        let held = raiser.text_at.and_then(|at| {
            let end = ends.next().map_or(index.sheet_data.end, |end| end.get() as usize);
            cell_text(&index.xml[at.get() as usize..end], strings, format.num_fmt.as_ref(), formats)
        });
        // Only text wraps.
        let held = held.filter(|(value, _)| format.turn.is_some() || value.side() == HAlign::Left);
        let turn = format.turn.filter(|_| held.is_some());
        let mut in_font = held.as_ref().filter(|_| time > 0).map(|(value, _)| format.fonts(value)).unwrap_or_default();
        if in_font.len() > 1 {
            let asking = in_font.len() * FONT_TIME;
            time = time.checked_sub(asking).unwrap_or_else(|| {
                in_font.clear();
                0
            });
        }
        let ruler = if in_font.is_empty() { rulers.of(&format.font).1.clone() } else { rulers.of_text(&in_font) };
        let line = ruler.px_of(0..usize::MAX);
        // Only a text wraps, which stands at the left, or in a turned cell where that has it.
        let side = turn.map_or(HAlign::Left, |turn| turn.sides(HAlign::Left, format.v_align).0);
        let indent = format.indents(side, || *step).iter().sum::<f64>();
        let need = |Extent { length, thick, .. }| turn.map_or(thick, |turn| turn.height(length + indent, thick));
        let one_line = Extent { lines: 1, length: 0.0, thick: line };
        let raises = in_font.len() > 1 && in_font.iter().any(|(_, font)| font.raises(&formats.normal.face))
            || in_font.iter().any(|(_, font)| font.face.size_pt > formats.normal.face.size_pt);
        // That of the cell itself, beside runs.
        let least = if turn.is_none() && formats.is_large(raiser.format) { rulers.of(&format.font).1.px_of(0..0) } else { 0.0 };
        let extent = held.filter(|_| format.wrap || turn.is_some()).map_or(one_line, |(value, text)| {
            let wraps = format.wrap && value.side() == HAlign::Left;
            let col = raiser.col.into();
            let column = index.col_px(col, mdw) - signs.at(raiser.row, col).map_or(0.0, Sign::room);
            let ends = match turn {
                None => Ends::At(room(column - indent)),
                Some(Turn::Stacked) => Ends::Letter { columns: wraps },
                // Measured in Excel for Mac: a quarter turned text has as many lines as its
                // column has room for beside each other, and the row is as low as they allow.
                Some(turn) if wraps && turn.is_quarter() => Ends::Within(((column / line) as usize).max(1)),
                Some(_) if wraps => Ends::At(f64::INFINITY),
                Some(_) => Ends::Never,
            };
            let by = Counting { text: 0, look: ruler.look(), ends, turn };
            counted.or_count(&text, by, || {
                // A number is as long as where it is fitted to its cell.
                let shown = matches!(value, CellValue::Number(_)).then(|| whole_of(&value, &text, format)).flatten();
                let text = shown.as_ref().map_or_else(|| text.get(), |shown| shown.with_pads(|c| c));
                extent(&text, ends, &ruler, &|extent| need(extent) >= HIGHEST_PX, &mut time)
            })
        });
        let need = need(extent).max(least).min(HIGHEST_PX) * 0.75;
        if (extent.lines > 1 || turn.is_some() || raises || least > 0.0) && need > index.default_row_height_pt {
            match fitted.last_mut() {
                Some((row, highest)) if *row == raiser.row => *highest = highest.max(need),
                _ => fitted.push((raiser.row, need)),
            }
        }
    }
    // Of a row that is there twice the height in the file counts.
    RowHeights::new(index.default_row_height_pt, fitted.into_iter().chain(index.given_heights()))
}

/// The extents of the shared strings that were counted last.
#[derive(Default)]
struct Counted(Vec<Option<(Counting, Extent)>>);

/// What the extent of a text hangs on.
#[derive(Clone, Copy, PartialEq)]
struct Counting {
    /// Where the string is in memory.
    text: usize,
    /// [`Ruler::look`](super::wrap::Ruler::look).
    look: u64,
    ends: Ends,
    /// It says how much of a long text is enough.
    turn: Option<Turn>,
}

impl Counted {
    /// The extent of `text` by the rest of `by`, from `count` if it is not known. One that
    /// only its cell has is counted each time.
    fn or_count(&mut self, text: &CellText, by: Counting, count: impl FnOnce() -> Extent) -> Extent {
        let CellText::Plain(text) = text else { return count() };
        if Rc::strong_count(text) == 1 {
            return count();
        }
        const PLACE_BITS: u32 = 15;
        self.0.resize(1 << PLACE_BITS, None);
        let key = Counting { text: text.as_ptr() as usize, ..by };
        let place = (mix([key.text as u64, key.look, key.ends.bits()]) >> (64 - PLACE_BITS)) as usize;
        // With two places for each, few push each other out by turns.
        let places = [place, place ^ 1];
        if let Some((_, extent)) = places.iter().filter_map(|&place| self.0[place]).find(|(known, _)| *known == key) {
            return extent;
        }
        let extent = count();
        let place = places.into_iter().find(|&place| self.0[place].is_none()).unwrap_or(place);
        self.0[place] = Some((key, extent));
        extent
    }
}
