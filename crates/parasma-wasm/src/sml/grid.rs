//! Grid geometry + print-page pagination.
//!
//! Turns a [`super::model::SheetModel`] (used range + column/row metadata) into
//! pixel geometry and paginates it into [`SheetPage`] structs, each with a
//! deterministic geometry hash (as the oracle tests do: plain structs +
//! page-count + geometry-hash snapshot against pinned baselines). No
//! wasm-bindgen / web-sys.
//!
//! Spec grounding (ECMA-376 §18):
//!  - §18.3.1.13  width (character units of MDW, padding included) → pixels,
//!    via the exact Truncate formulas (the 8.7109375→61px worked example is
//!    the unit-test vector).
//!  - §18.3.1.35  dimension → the used range walked here for pagination.
//!  - §18.3.1.73  row@ht in POINTS → px via `engine::units::pt_to_px`.
//!  - §18.3.1.81  sheetFormatPr defaults.

use std::rc::Rc;

use crate::cull::Rect;
use crate::engine::transform::Xywh;

use super::blank::{format_at, written, Blank, Blanks, Place};
use super::filter::Filters;
use super::notes::Notes;
use super::format::{CellFormat, CellFormats};
use super::heights::RowHeights;
use super::look::Looks;
use super::merges::{MergeRegion, Merges, Outline, Walk};
use super::model::{col_run, CellModel, CellText, CellValue, ColRun, ColWidth, RowData, SheetModel, ViewFlags};
use super::heads::PageHeads;
use super::objects::{self, PageObject, Placed, SheetObject};
use super::page_setup::{OnPaper, PageSetup, Scaling, PERCENT};
use super::prints::{before, Prints, Stretch};
use super::reads::{Book, Reads};
use super::rules::{Ruled, RuleWalk, Rules, Visual};
use super::sign::Sign;
use super::spark::Sparks;
use super::table::Tables;

/// §18.3.1.13: convert a column's CHARACTER-UNIT width to a file `@width`
/// double, given the Maximum Digit Width in pixels:
///   `width = Truncate((chars*MDW + 5)/MDW * 256)/256`
/// (5 = 4px margin + 1px gridline padding). This is the value Excel persists.
pub(crate) fn chars_to_file_width(chars: f64, mdw: f64) -> f64 {
    let raw = (chars * mdw + 5.0) / mdw * 256.0;
    raw.trunc() / 256.0
}

/// §18.3.1.13: convert a file `@width` double to a runtime PIXEL width:
///   `px = Truncate(((256*width + Truncate(128/MDW))/256) * MDW)`
/// Worked vector: width 8.7109375, MDW 7 → 61 pixels. The padding is in the
/// file's width already. A width below zero, which no column has, is zero.
pub(crate) fn file_width_to_px(width: f64, mdw: f64) -> f64 {
    let inner = (128.0 / mdw).trunc();
    let raw = ((256.0 * width + inner) / 256.0) * mdw;
    raw.trunc().max(0.0)
}

impl ColWidth {
    /// The pixels of this width for a Maximum Digit Width of `mdw`.
    pub(crate) fn px(self, mdw: f64) -> f64 {
        match self {
            ColWidth::Stored(width) => file_width_to_px(width, mdw),
            ColWidth::Digits(n) => file_width_to_px(chars_to_file_width(f64::from(n), mdw), mdw),
        }
    }
}

/// The pixels the 1-based column `col` takes: none when it is hidden, else the
/// width of its `<col>` run (§18.3.1.13), else the sheet's default (§18.3.1.81).
/// Every rail is built from this.
pub(crate) fn col_px(runs: &[ColRun], default: ColWidth, col: u32, mdw: f64) -> f64 {
    let run = col_run(runs, col);
    if run.is_some_and(|r| r.hidden) {
        return 0.0;
    }
    run.and_then(|r| r.width).map_or(default, ColWidth::Stored).px(mdw)
}

/// One painted cell on a page, in page-local pixel coordinates.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageCell {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
    pub(crate) text: CellText,
    /// The width that the text has: that of the cell, and of the empty ones after it
    /// that have a part in it ([`RowData::runs`]). Declared: a page has the part of
    /// them that lies there, as for a merged region.
    pub(crate) text_w: f64,
    pub(crate) value: CellValue,
    /// Its format, with what the style of a table and rules lay over it.
    pub(crate) look: Rc<CellFormat>,
    /// What rules draw in it, over its fill and under its text.
    pub(crate) visual: Option<Box<Visual>>,
    /// What stands before its text, if it is the label of an item of a pivot table.
    pub(crate) sign: Option<Sign>,
    /// A1-style reference (formula-bar readout / future selection addressing).
    pub(crate) ref_a1: String,
    /// The border of a merged region (§18.3.1.55), which this is as a whole: its
    /// box spans the region, and the cells under it are on no page. `None` for a
    /// cell alone, whose format has its borders.
    pub(crate) merged: Option<Box<Outline>>,
}

impl PageCell {
    /// Whether `view` has a part of the columns that it is in.
    pub(super) fn is_within(&self, view: Rect) -> bool {
        self.x < view.x1 && self.x + self.w > view.x0
    }
}

/// One print page of a sheet: the gridline column-x and row-y rails (page-local)
/// plus the cells that fall on it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetPage {
    pub(crate) sheet_name: Rc<str>,
    /// Vertical gridline x-positions (page-local px), left-to-right, including
    /// the right edge.
    pub(crate) col_rails: Vec<f64>,
    /// Horizontal gridline y-positions (page-local px), top-to-bottom, including
    /// the bottom edge.
    pub(crate) row_rails: Vec<f64>,
    pub(crate) cells: Vec<PageCell>,
    /// The cells that the sheet does not write and that have a look all the same.
    pub(crate) blanks: Vec<Blank>,
    /// The sheet's `<col>` records, which say how `blanks` look.
    pub(crate) columns: Rc<[ColRun]>,
    /// The workbook's formats, which `blanks` name.
    pub(crate) formats: Rc<CellFormats>,
    /// The sheet's tables, which some of `blanks` are in.
    pub(crate) tables: Rc<Tables>,
    /// Its rules, which show in some of `blanks`.
    pub(crate) rules: Rc<Rules>,
    /// Its sparklines, and the boxes of those that the page has, each by its place among them.
    pub(crate) sparks: Rc<Sparks>,
    pub(crate) spark_boxes: Vec<(u16, Xywh)>,
    /// Its filters, whose buttons the painter draws. Paper has none.
    pub(crate) filters: Rc<Filters>,
    /// Its notes, whose marks the painter draws. Paper has none.
    pub(crate) notes: Rc<Notes>,
    pub(crate) view: ViewFlags,
    /// Total content width / height used on this page (px).
    pub(crate) content_w: f64,
    pub(crate) content_h: f64,
    /// Where a text ends at the latest that runs over the empty cells beside it.
    pub(crate) texts_end: f64,
    /// 1-based column number of the page's FIRST column rail (header gutters).
    /// Under wide-sheet column tiling this is the band's start column. The painter
    /// derives each column-letter label as `col_letters(first_col + k)` for the
    /// k-th rail span.
    pub(crate) first_col: u32,
    /// 1-based row number for each row band on the page (header gutters), parallel
    /// to the gaps between `row_rails` (one entry per band, so `row_numbers.len()
    /// == row_rails.len() - 1`). The painter draws these in the left gutter.
    pub(crate) row_numbers: Vec<u32>,
    /// What is drawn on it, in page-local px: on the grid all of the sheet, on paper
    /// what lies on this page. The painter draws it LAST (Excel's drawing layer
    /// floats above the grid).
    pub(crate) objects: Rc<[PageObject]>,
    /// What it has once more on paper of the rows and the columns before it (§18.2.5
    /// `_xlnm.Print_Titles`): the rows above its cells, the columns at the left of them, and the
    /// corner between the two, each with its place on the page.
    pub(crate) titles: Vec<((f64, f64), SheetPage)>,
    /// The place of its own cells, beside and below those.
    pub(crate) own_at: (f64, f64),
    pub(crate) heads: PageHeads,
    /// Its paper, and where on it all this is.
    pub(crate) on_paper: OnPaper,
}

impl SheetPage {
    /// Its own cells and its titles, each with its place on the page.
    pub(crate) fn parts(&self) -> impl Iterator<Item = ((f64, f64), &SheetPage)> {
        std::iter::once((self.own_at, self)).chain(self.titles.iter().map(|(at, part)| (*at, part)))
    }

    /// The part that has a point of the page, and where in it that is.
    pub(crate) fn part_at(&self, (x, y): (f64, f64)) -> (&SheetPage, (f64, f64)) {
        let has = |(at, part): &((f64, f64), &SheetPage)| (at.0..at.0 + part.content_w).contains(&x) && (at.1..at.1 + part.content_h).contains(&y);
        let ((left, top), part) = self.parts().skip(1).find(has).unwrap_or((self.own_at, self));
        (part, (x - left, y - top))
    }

    /// The same for a point of the paper, `None` if it is beside the cells and their titles.
    pub(crate) fn part_on_paper(&self, at: (f64, f64)) -> Option<(&SheetPage, (f64, f64))> {
        let ((x, y), (left, top), (w, h)) = (self.on_paper.inside(at), gutter_dims(self), self.size());
        let (x, y) = (x - left, y - top);
        ((0.0..=w).contains(&x) && (0.0..=h).contains(&y)).then(|| self.part_at((x, y)))
    }

    /// How wide and high it is with its titles.
    pub(crate) fn size(&self) -> (f64, f64) {
        (self.own_at.0 + self.content_w, self.own_at.1 + self.content_h)
    }
}

/// What a page has room for between its margins: the header gutters and the cells
/// beside and below them. Page-local origin is its top left corner.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageBox {
    // `width` drives column-band tiling: the usable width per page is
    // `width - row_gutter`, and a sheet wider than that splits into bands emitted
    // one after the other. `height`, less the column gutter, drives row pagination.
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl PageBox {
    pub(crate) fn of(setup: &PageSetup) -> Self {
        PageBox { width: setup.room.2, height: setup.room.3 }
    }
}

/// One column band of a wide sheet (column tiling): a contiguous run of
/// columns `band_min_col..=band_max_col` that fits one print-page width, with
/// band-LOCAL x rails restarting at 0 (so each band paints from its own left
/// edge). `plan_pages` walks the columns greedily filling bands to the
/// usable page width.
pub(crate) struct ColBand {
    pub(crate) min_col: u32,
    pub(crate) max_col: u32,
    /// Band-local x rails: `col_x[k]` is the left edge of the (`min_col`+k)-th
    /// column relative to the band's left, the last entry the band's right edge.
    pub(crate) col_x: Vec<f64>,
    /// Total band width in px (= `col_x.last()`).
    pub(crate) content_w: f64,
    /// The band's absolute left edge in sheet content space (cumulative width
    /// of the columns before the band — picture re-basing).
    pub(crate) x0: f64,
    /// The columns that its pages have once more at their left.
    pub(crate) titles: Option<Rc<ColBand>>,
}

impl ColBand {
    /// The columns from the first to the last of `cols` as one band.
    fn of(col_px: &dyn Fn(u32) -> f64, lefts: &[f64], cols: Stretch) -> Self {
        split_col_bands(col_px, lefts, cols, None, &[], f64::INFINITY).remove(0)
    }
}

/// Greedily split the columns from the first to the last of `cols` into column bands that
/// each fit the usable page width, beside what of `titles` comes before them. Mirrors the
/// single-oversized guard of [`split_rows`]: a column
/// wider than the whole usable width still gets its own band rather than
/// producing a zero-column band. Each of `breaks` begins one too. `usable_w` is the page content width after the
/// row gutter is reserved (gutters consume width); a [`PageBox`] has no margins. `col_px` is the §18.3.1.13
/// pixel width of a 1-based column ([`col_px`]), and `lefts` has the left edge of each
/// on the sheet.
fn split_col_bands(col_px: &dyn Fn(u32) -> f64, lefts: &[f64], (min_col, max_col): Stretch, titles: Option<Stretch>, breaks: &[u32], usable_w: f64) -> Vec<ColBand> {
    let mut bands: Vec<ColBand> = Vec::new();
    let mut band_min = min_col;
    let mut col_x: Vec<f64> = vec![0.0];
    // The left edge of the band, and how wide it is so far.
    let (mut x0, mut x) = (lefts[min_col as usize - 1], 0.0);
    // Most bands have the same titles, and those are kept once.
    let mut last: Option<Rc<ColBand>> = None;
    let mut titled = |first| {
        last = before(titles, first).map(|cols| match last.take() {
            Some(same) if (same.min_col, same.max_col) == cols => same,
            _ => Rc::new(ColBand::of(col_px, lefts, cols)),
        });
        last.clone()
    };
    let mut beside = titled(band_min);
    let mut breaks = Breaks::after(breaks, min_col);
    for c in min_col..=max_col {
        let cw = col_px(c);
        // Start a new band when adding this column would overflow the usable
        // width AND the band already holds at least one column (a single
        // oversized column still gets its own band — the row-loop guard).
        let is_full = c > band_min && beside.as_ref().map_or(0.0, |titles| titles.content_w) + x + cw > usable_w;
        if breaks.is_due(c, cw) && x > 0.0 || is_full {
            bands.push(ColBand {
                min_col: band_min,
                max_col: c - 1,
                col_x: std::mem::replace(&mut col_x, vec![0.0]),
                content_w: x,
                x0,
                titles: std::mem::replace(&mut beside, titled(c)),
            });
            band_min = c;
            x0 += x;
            x = 0.0;
        }
        x += cw;
        col_x.push(x);
    }
    bands.push(ColBand { min_col: band_min, max_col, col_x, content_w: x, x0, titles: beside });
    bands
}

/// The breaks of a sheet on a walk over its rows or its columns. One before something hidden
/// comes with the next that shows, so that no page has hidden ones alone.
struct Breaks<'a>(std::iter::Peekable<std::iter::Copied<std::slice::Iter<'a, u32>>>);

impl<'a> Breaks<'a> {
    /// Those of `breaks` that come after `first`.
    fn after(breaks: &'a [u32], first: u32) -> Self {
        Breaks(breaks[breaks.partition_point(|at| *at <= first)..].iter().copied().peekable())
    }

    /// Whether there is one before the row or the column `at`, which has this size. They are
    /// asked for one after the other.
    fn is_due(&mut self, at: u32, size: f64) -> bool {
        let mut is_due = false;
        while size > 0.0 && self.0.next_if(|first| *first <= at).is_some() {
            is_due = true;
        }
        is_due
    }
}

/// Split the rows from the first to the last of `rows` into those of a page each, which are at
/// most `page_h` high with what of `titles` comes before them. Each of `breaks` begins a page.
///
/// The walk is over NUMBERS only — one pass, shared by every band of an area (heights
/// are band-independent, so the ranges are too).
fn split_rows(heights: &RowHeights, (min_row, max_row): Stretch, titles: Option<Stretch>, breaks: &[u32], page_h: f64) -> Vec<RowRange> {
    let titled = |first| before(titles, first).map_or(0.0, |(from, to)| heights.between(from, to + 1));
    let mut ranges = Vec::new();
    let (mut start, mut above, mut used) = (min_row, titled(min_row), 0.0);
    // Running absolute y, which is `row_top(r)` at row r.
    let mut y_abs = heights.between(1, min_row);
    let mut y_start = y_abs;
    let mut breaks = Breaks::after(breaks, min_row);
    for (r, h) in (min_row..=max_row).zip(heights.from(min_row)) {
        // Paginate: if adding this row overflows the page (and the page
        // already has at least one row), close it first. A single oversized
        // row still gets its own page rather than looping forever.
        if breaks.is_due(r, h) && used > 0.0 || r > start && above + used + h > page_h {
            ranges.push((start, r - 1, y_start, used));
            (start, above, used) = (r, titled(r), 0.0);
            y_start = y_abs;
        }
        used += h;
        y_abs += h;
    }
    ranges.push((start, max_row, y_start, used));
    ranges
}

/// The first and the last row of a page, where they begin on the sheet and how high they are.
type RowRange = (u32, u32, f64, f64);

/// Synthesized used range for an EMPTY sheet: enough rows/columns to read
/// as a blank spreadsheet grid while fitting one print page (9 default
/// 8-char columns ≈ 550px wide, 25 default 15pt rows ≈ 500px tall).
/// (`pub(crate)`: the Grid-v2 index synthesizes the SAME default range so its
/// closed-form extent matches `paginate`'s synthesis exactly.)
pub(crate) const EMPTY_SHEET_DEFAULT_ROWS: u32 = 25;
pub(crate) const EMPTY_SHEET_DEFAULT_COLS: u32 = 9;

/// Lay a sheet out into print pages.
///
/// Splits the sheet, from A1 to the end of its used range (§18.3.1.35), into
/// column BANDS that each fit one print-page width (tiling), then walks each
/// band column-by-column for x rails and row-by-row for y rails, paginating
/// whenever the next row would overflow the page height.
/// Missing rows/cells are EMPTY — they still occupy a default-height rail so the
/// grid stays aligned (a sparse sheet is not a collapsed sheet).
pub(crate) fn paginate(model: &SheetModel, page: PageBox, book: &dyn Book) -> Vec<SheetPage> {
    let col_px = |c: u32| col_px(&model.col_runs, model.default_col_width, c, model.mdw);
    let plan = plan_pages(
        PlanInput {
            name: model.name.as_str().into(),
            formats: model.formats.clone(),
            view: model.view,
            dims: model.dimensions,
            heights: model.heights.clone(),
            columns: model.col_runs.clone(),
            col_px: &col_px,
            objects: &model.objects,
            merges: model.merges.clone(),
            tables: model.tables.clone(),
            rules: model.rules.clone(),
            sparks: model.sparks.clone(),
            prints: model.prints.clone(),
        },
        page,
    );
    // Map the rows for O(1) lookup (last duplicate wins — the HashMap-insert
    // rule the original single-pass paginate applied).
    let rows: std::collections::HashMap<u32, &RowData> = model.rows.iter().map(|rd| (rd.row, rd)).collect();
    (0..plan.pages.len()).map(|i| fill_plan_page(&plan, i, |r| rows.get(&r).copied(), book)).collect()
}

// ─── Grid v2: lazy pagination — plan (metadata math) + per-page fill ─────────

/// The metadata a sheet pagination plan is computed from — NO cells. Both the
/// eager [`paginate`] (from a materialized `SheetModel`) and the lazy
/// path (straight off the `SheetIndex`) build one of these, so the page
/// boundaries are identical BY CONSTRUCTION (the same code runs the same
/// FP-accumulation over the same heights).
pub(crate) struct PlanInput<'a> {
    pub(crate) name: Rc<str>,
    pub(crate) formats: Rc<CellFormats>,
    pub(crate) view: ViewFlags,
    /// The pagination range (§18.3.1.35 used range / lazy print clip);
    /// `None` → the empty-sheet default-grid synthesis.
    pub(crate) dims: Option<(u32, u32, u32, u32)>,
    pub(crate) heights: Rc<RowHeights>,
    /// The sheet's `<col>` records.
    pub(crate) columns: Rc<[ColRun]>,
    /// The pixels of a 1-based column ([`col_px`]).
    pub(crate) col_px: &'a dyn Fn(u32) -> f64,
    pub(crate) objects: &'a [SheetObject],
    pub(crate) merges: Rc<Merges>,
    pub(crate) tables: Rc<Tables>,
    pub(crate) rules: Rc<Rules>,
    pub(crate) sparks: Rc<Sparks>,
    pub(crate) prints: Rc<Prints>,
}

impl PlanInput<'_> {
    /// The plan with these bands, objects that print and pages, those of each of the `areas`
    /// after the others.
    fn plan(self, bands: Vec<ColBand>, objects: Vec<PageObject>, pages: Vec<PlanPage>, areas: Vec<PrintedArea>, title_rows: Option<Stretch>, scale: f64) -> SheetPlan {
        SheetPlan {
            name: self.name,
            formats: self.formats,
            columns: self.columns,
            view: self.view,
            heights: self.heights,
            bands,
            objects,
            merges: self.merges,
            tables: self.tables,
            rules: self.rules,
            sparks: self.sparks,
            prints: self.prints,
            pages,
            areas,
            title_rows,
            scale,
        }
    }
}

/// The most pages a workbook is laid out into. Two cells in opposite corners of
/// a sheet are 27 million, each with a record here and one in the page around
/// the viewer. The grid shows the whole sheet either way. Declared: what would
/// print after the last of these pages is not to be seen as a page.
pub(crate) const MAX_PAGES: usize = 500_000;

/// The most empty pages before what a sheet has first. A cell in the last row and
/// column comes after 28 million of them.
const MAX_PAGES_BEFORE: usize = 1_000;

/// One planned print page: a column band + an inclusive row range. Pure
/// numbers — the cells materialize on first paint, through the chunk
/// path, when the page becomes visible.
pub(crate) struct PlanPage {
    /// Index into [`SheetPlan::bands`].
    pub(crate) band: usize,
    /// First/last (inclusive) row on the page.
    pub(crate) r0: u32,
    pub(crate) r1: u32,
    /// Absolute content-y of `r0`'s top edge (the flush `row_top` FP order:
    /// the same sequential height accumulation from the first row).
    pub(crate) y0: f64,
    /// Page content height (the sequential sum of the page's row heights).
    pub(crate) content_h: f64,
}

/// A sheet's full pagination plan: bands + page row-ranges + the height/image
/// metadata each page fill needs. O(#pages + #cols) storage.
pub(crate) struct SheetPlan {
    pub(crate) name: Rc<str>,
    pub(crate) formats: Rc<CellFormats>,
    pub(crate) columns: Rc<[ColRun]>,
    pub(crate) view: ViewFlags,
    heights: Rc<RowHeights>,
    pub(crate) bands: Vec<ColBand>,
    /// What paper has of the drawing, in content space (0, 0 is the corner of A1).
    pub(crate) objects: Vec<PageObject>,
    pub(crate) merges: Rc<Merges>,
    tables: Rc<Tables>,
    rules: Rc<Rules>,
    sparks: Rc<Sparks>,
    pub(crate) prints: Rc<Prints>,
    /// Those of one area after those of another, and none after [`MAX_PAGES`].
    pub(crate) pages: Vec<PlanPage>,
    areas: Vec<PrintedArea>,
    /// The rows that the pages after them have once more. The columns are in the bands.
    title_rows: Option<Stretch>,
    /// How many pixels of the paper one of the pages is.
    scale: f64,
}

/// The pages of one area that is printed (§18.2.5 `_xlnm.Print_Area`), or of all of the sheet:
/// bands that each have the same row ranges.
struct PrintedArea {
    first_page: usize,
    /// The places of its bands.
    bands: std::ops::Range<usize>,
    /// The last row of each range.
    last_rows: Vec<u32>,
}

impl PrintedArea {
    /// The page of the band and the range at these places in it: band after band, or range after
    /// range if the pages go `over_then_down` (§18.18.51).
    fn page(&self, over_then_down: bool, band: usize, range: usize) -> usize {
        self.first_page + if over_then_down { range * self.bands.len() + band } else { band * self.last_rows.len() + range }
    }
}

impl SheetPlan {
    /// The page a cell prints on, `None` for a cell that is on none. It is not one that has the
    /// cell among its titles.
    pub(crate) fn page_of(&self, row: u32, col: u32) -> Option<usize> {
        self.areas.iter().find_map(|area| {
            let bands = &self.bands[area.bands.clone()];
            let (band, range) = (bands.partition_point(|b| b.max_col < col), area.last_rows.partition_point(|last| *last < row));
            if range == area.last_rows.len() || bands.get(band)?.min_col > col {
                return None;
            }
            let page = area.page(self.prints.setup.over_then_down, band, range);
            (self.pages.get(page)?.r0 <= row).then_some(page)
        })
    }

    /// The rows that a page has once more.
    pub(crate) fn title_rows(&self, page_no: usize) -> Option<Stretch> {
        before(self.title_rows, self.pages[page_no].r0)
    }

    /// A SKELETON `SheetPage` for streaming at load: correct identity
    /// (sheet name → `sheet_spans`), band geometry extents and flags, but NO
    /// rails/cells — those fill on first paint via `fill_plan_page`.
    pub(crate) fn skeleton_page(&self, page_no: usize) -> SheetPage {
        let pp = &self.pages[page_no];
        self.skeleton(&self.bands[pp.band], pp.content_h)
    }

    /// The same of the rows of a page, or of its titles, so high together, in the columns of `band`.
    fn skeleton(&self, band: &ColBand, content_h: f64) -> SheetPage {
        SheetPage {
            sheet_name: self.name.clone(),
            col_rails: Vec::new(),
            row_rails: Vec::new(),
            cells: Vec::new(),
            blanks: Vec::new(),
            columns: self.columns.clone(),
            formats: self.formats.clone(),
            tables: self.tables.clone(),
            rules: self.rules.clone(),
            sparks: self.sparks.clone(),
            spark_boxes: Vec::new(),
            filters: Default::default(),
            notes: Default::default(),
            view: self.view,
            content_w: band.content_w,
            content_h,
            texts_end: band.content_w,
            first_col: band.min_col,
            row_numbers: Vec::new(),
            objects: Rc::default(),
            titles: Vec::new(),
            own_at: (0.0, 0.0),
            heads: PageHeads::default(),
            on_paper: OnPaper::new(&self.prints.setup),
        }
    }
}

/// Compute a sheet's pagination plan from metadata alone — a walk over
/// NUMBERS, not cells. This is the load-bearing
/// extraction behind both [`paginate`] (eager, model-fed) and the lazy
/// path (index-fed): page row-ranges fall out of one sequential walk over the
/// row heights (default runs + `@ht` exceptions — the EXACT `used + h >
/// page.height` accumulation the original single-pass paginate ran, so
/// boundaries are bit-identical); column bands from the §18.3.1.13 col runs;
/// the drawing extension from the anchor metadata. No cell is touched.
///
/// Where the workbook says which areas of the sheet are printed (§18.2.5 `_xlnm.Print_Area`),
/// it is those alone, each from a page of its own on, and else all from A1 on. Rows or columns
/// that are on every page once more ([`Prints`]) take their part of its room. Declared: they are
/// not there if they leave none.
///
/// A sheet can ask to be on so many pages (§18.3.1.65 `@fitToPage`). It is then as large as that
/// lets it be, in whole percent from 10 to 100. Declared, as the standard does not say it: it is
/// never made larger for that, and on more pages if 10 percent are too many. Its breaks do not
/// count. Of several areas each is on so many pages, and all are as small as the one that has to
/// be smallest.
///
/// A chart sheet has the one page that its file asks for, whatever `page` is. Declared: one
/// without a drawing, which the standard does not allow (§18.3.1.12), has a white page too.
pub(crate) fn plan_pages(input: PlanInput, page: PageBox) -> SheetPlan {
    if input.view.is_chart {
        let (_, _, content_w, content_h) = input.prints.setup.room;
        let mut objects = objects::place_on_page(input.objects, (content_w, content_h));
        objects.retain(|object| object.prints);
        let band = ColBand { min_col: 1, max_col: 0, col_x: vec![0.0], content_w, x0: 0.0, titles: None };
        let page = PlanPage { band: 0, r0: 1, r1: 0, y0: 0.0, content_h };
        let area = PrintedArea { first_page: 0, bands: 0..1, last_rows: vec![0] };
        return input.plan(vec![band], objects, vec![page], vec![area], None, 1.0);
    }
    // An EMPTY sheet (no populated rows → `dims` None, §18.3.1.35)
    // synthesizes a default used range instead of yielding zero pages. Zero
    // pages would mean the sheet never appeared in `sheet_spans` — its tab would
    // vanish (a blank sheet would read as "missing"). A blank default grid
    // gives the sheet a page + tab, matching Excel's empty-grid presentation.
    // `continuous_page` routes through here too, so the grid view gets the same
    // synthesized extent.
    let (_, _, max_row, max_col) =
        input.dims.unwrap_or((1, 1, EMPTY_SHEET_DEFAULT_ROWS, EMPTY_SHEET_DEFAULT_COLS));
    // A file can have a row 0, which is not on the sheet, and nothing else.
    let (mut max_row, mut max_col) = (max_row.max(1), max_col.max(1));

    // ── What is drawn on the sheet → absolute pixel frames (§20.5) ───────────
    // Grid-absolute coordinates: (0, 0) is the corner of A1. `col_left`/`row_top`
    // give a 1-based column/row's leading edge — columns/rows outside the used
    // range fall back to the sheet defaults, exactly like the band/rail walk
    // below, so an anchor beyond the data range still lands where Excel puts it.
    let col_px = input.col_px;
    let heights = &input.heights;
    let col_left = |c: u32| -> f64 { (1..c).map(col_px).sum() };
    let row_top = |r: u32| heights.between(1, r);
    // As in Excel, an object after the last cell makes more pages, but not one that is
    // hidden or does not print.
    let mut objects = objects::place(input.objects, col_px, &row_top);
    objects.retain(|object| object.prints);
    // Extend the used range so the pages cover them all — Excel's grid extends past
    // the data under a floating drawing. Incremental right/bottom edges keep this
    // O(extension), capped at the sheet limits.
    {
        let (far_x, far_y) = objects::far_corner(&objects);
        let mut right = col_left(max_col + 1);
        while right < far_x - 0.01 && max_col < 16_384 {
            max_col += 1;
            right += col_px(max_col);
        }
        let mut bottom = row_top(max_row + 1);
        while bottom < far_y - 0.01 && max_row < 1_048_576 {
            max_row += 1;
            bottom += heights.of(max_row);
        }
    }

    let areas = input.prints.printed((max_row, max_col));
    // ── Column bands (§18.3.1.13 widths, page-width tiling) ──────────────────
    // The row gutter (left band, holds row numbers) consumes page width, so the
    // usable width for columns is the page width minus the gutter. The gutter
    // width depends only on the digit count of the largest row number, which is
    // page-independent (the last row of all areas), so it is computed once here.
    let gutters = gutters(input.view.headings, areas.iter().map(|area| area.max_row).max().unwrap_or(max_row));
    let usable_w = |scale: f64| (page.width / scale - gutters.0).max(1.0);
    let usable_h = |scale: f64| (page.height / scale - gutters.1).max(1.0);
    let last_col = areas.iter().map(|area| area.max_col).max().unwrap_or(max_col);
    let mut lefts = vec![0.0];
    lefts.extend((1..last_col).map(col_px).scan(0.0, |x, width| {
        *x += width;
        Some(*x)
    }));
    let title_cols = |scale| input.prints.cols.filter(|&(from, to)| (from..=to).map(col_px).sum::<f64>() < usable_w(scale));
    let title_rows = |scale| input.prints.rows.filter(|&(from, to)| heights.between(from, to + 1) < usable_h(scale));
    let bands_of = |area: &MergeRegion, scale: f64, breaks: &[u32]| {
        split_col_bands(col_px, &lefts, (area.min_col, area.max_col), title_cols(scale), breaks, usable_w(scale))
    };
    let ranges_of = |area: &MergeRegion, scale: f64, breaks: &[u32]| split_rows(heights, (area.min_row, area.max_row), title_rows(scale), breaks, usable_h(scale));

    let setup = &input.prints.setup;
    let (scale, [row_breaks, col_breaks]) = match setup.scaling {
        Scaling::By(scale) => (scale, setup.breaks.each_ref().map(|breaks| &breaks[..])),
        Scaling::Into { wide, high } => {
            let fits = |percent: &u32| {
                let scale = f64::from(*percent) / 100.0;
                let is_in = |pages: usize, most: u32| pages <= most as usize;
                areas.iter().all(|area| {
                    (wide == 0 || is_in(bands_of(area, scale, &[]).len(), wide)) && (high == 0 || is_in(ranges_of(area, scale, &[]).len(), high))
                })
            };
            let percents: Vec<u32> = (*PERCENT.start()..=100).collect();
            let largest = percents.partition_point(fits).saturating_sub(1);
            (f64::from(percents[largest]) / 100.0, [&[][..]; 2])
        }
    };

    // The pages begin at A1, as in Excel, however far on the first cell is. Declared:
    // - What is empty before it is on paper as empty pages. Excel leaves some of them out.
    // - More than MAX_PAGES_BEFORE of them are left out, all together, and the pages begin
    //   with those that have the first column and the first row of what the sheet has.
    // An area that the workbook names is there as a whole.
    let first = if input.prints.areas.is_empty() {
        let cell = input.dims.map(|(row, col, ..)| (col_left(col.min(max_col)), row_top(row.clamp(1, max_row))));
        let corners = objects.iter().map(PageObject::bounds).map(|(x, y, ..)| (x, y)).chain(cell);
        corners.reduce(|a, b| (a.0.min(b.0), a.1.min(b.1)))
    } else {
        None
    };

    let (mut bands, mut pages, mut printed) = (Vec::new(), Vec::new(), Vec::new());
    for area in areas {
        let mut own = bands_of(&area, scale, col_breaks);
        // The row walk (§18.3.1.63): page row-ranges from heights alone.
        let mut ranges = ranges_of(&area, scale, row_breaks);

        if let Some((x, y)) = first {
            let across = own.iter().take(own.len() - 1).take_while(|band| band.x0 + band.content_w < x + 0.01).count();
            let down = ranges.iter().take(ranges.len() - 1).take_while(|(_, _, y0, height)| y0 + height < y + 0.01).count();
            if across * ranges.len() + (own.len() - across) * down > MAX_PAGES_BEFORE {
                own.drain(..across);
                ranges.drain(..down);
            }
        }

        let (first_band, left) = (bands.len(), MAX_PAGES - pages.len());
        printed.push(PrintedArea { first_page: pages.len(), bands: first_band..first_band + own.len(), last_rows: ranges.iter().map(|range| range.1).collect() });
        let page = |band: usize, &(r0, r1, y0, content_h): &RowRange| PlanPage { band: first_band + band, r0, r1, y0, content_h };
        if setup.over_then_down {
            pages.extend(ranges.iter().flat_map(|range| (0..own.len()).map(move |band| page(band, range))).take(left));
        } else {
            pages.extend((0..own.len()).flat_map(|band| ranges.iter().map(move |range| page(band, range))).take(left));
        }
        bands.extend(own);
    }

    let title_rows = title_rows(scale);
    input.plan(bands, objects, pages, printed, title_rows, scale)
}

/// Materialize ONE planned page into a full `SheetPage` — the original
/// `paginate` flush body, fed by a row-content lookup instead of a whole-sheet
/// map. `row_at(r)` returns row `r` (eager: the model's row map; lazy: the chunk
/// LRU via `RowsView::lookup`) or `None` for an absent row (it still occupies its
/// rail — a sparse sheet is not a collapsed sheet).
pub(crate) fn fill_plan_page<'a>(
    plan: &SheetPlan,
    page_no: usize,
    row_at: impl Fn(u32) -> Option<&'a RowData>,
    book: &dyn Book,
) -> SheetPage {
    let pp = &plan.pages[page_no];
    let band = &plan.bands[pp.band];
    let part = |band: &ColBand, rows: Stretch, y0: f64, content_h: f64| {
        let mut part = plan.skeleton(band, content_h);
        if !plan.view.is_chart {
            part.col_rails = band.col_x.clone();
            fill_page(&mut part, rows, 0.0, &plan.heights, &plan.merges, true, &row_at, book);
        }

        // What lies on THIS part of the drawing: its absolute window is
        // [band.x0, band.x0+content_w) × [y0, y0+content_h). An object keeps its FULL
        // frame, re-based to page-local coordinates (the painter clips at the
        // content rect, so one that spans a page break shows its slice on each page).
        // Declared, not known of Excel: so one on rows or columns that every page has once
        // more is on every page.
        let window = Rect { x0: band.x0, y0, x1: band.x0 + band.content_w, y1: y0 + content_h };
        part.objects = plan.objects.iter().filter(|object| object.is_on(&window)).map(|object| object.on_page((window.x0, window.y0))).collect();
        part
    };
    let mut page = part(band, (pp.r0, pp.r1), pp.y0, pp.content_h);
    page.heads = plan.prints.heads.on_page(page_no, plan.pages.len(), &plan.name, book);
    let above = plan.title_rows(page_no).map(|rows| (rows, plan.heights.between(1, rows.0), plan.heights.between(rows.0, rows.1 + 1)));
    let above = above.filter(|(.., height)| *height > 0.0);
    let beside = band.titles.as_deref().filter(|titles| titles.content_w > 0.0);
    page.own_at = (beside.map_or(0.0, |titles| titles.content_w), above.map_or(0.0, |(.., height)| height));
    if let Some((rows, y0, height)) = above {
        page.titles.push(((page.own_at.0, 0.0), part(band, rows, y0, height)));
        page.titles.extend(beside.map(|titles| ((0.0, 0.0), part(titles, rows, y0, height))));
    }
    page.titles.extend(beside.map(|titles| ((0.0, page.own_at.1), part(titles, (pp.r0, pp.r1), pp.y0, pp.content_h))));
    let (gutters, size) = (gutter_dims(&page), page.size());
    page.on_paper = OnPaper::of(&plan.prints.setup, plan.scale, (gutters.0 + size.0, gutters.1 + size.1));
    // Beside the last columns there is nothing but the margin. Declared: a text that is longer
    // than that is cut off there, and asks for no further page. Of an area that the workbook
    // names nothing goes beyond it.
    if plan.prints.areas.is_empty() && pp.band + 1 == plan.bands.len() {
        let (left, _, width, _) = plan.prints.setup.room;
        let margin = page.on_paper.inside((left + width, 0.0)).0 - gutters.0 - page.own_at.0;
        page.texts_end = page.content_w.max(margin);
        // The rows above its cells are in the same columns.
        for (_, above) in page.titles.iter_mut().filter(|(_, titles)| titles.first_col == band.min_col) {
            above.texts_end = page.texts_end;
        }
    }
    page
}

/// Put the rows `r0..=r1` of a sheet on `page`, which has its columns already:
/// their rails, the first of them at `y`, and their cells. The grid and paper
/// both take this way, so a sheet looks alike on them.
///
/// A merged region is one cell, with the text and the fill of its first one
/// (§18.3.1.55). On the grid it has its whole size, so that its text stands still
/// while a part of it is scrolled away. On `paper` a page has the part of it that
/// lies there, with the fill and the borders of that part. Declared, not measured in
/// Excel: the text, a data bar, an icon and a sparkline are only on the page with the first
/// cell, set as if the part there were all. The standard does not say what becomes of a region
/// over two pages.
///
/// The rules (§18.3.1.10) that are for the first cell of a region are asked for all of it,
/// and those for the cells under it are not, as measured in Excel for Mac. They can read any
/// cell of the `book`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_page<'a>(
    page: &mut SheetPage,
    (r0, r1): (u32, u32),
    y: f64,
    heights: &RowHeights,
    merges: &Merges,
    paper: bool,
    row_at: impl Fn(u32) -> Option<&'a RowData>,
    book: &dyn Book,
) {
    page.row_numbers = (r0..=r1).collect();
    page.row_rails = vec![y];
    // Row by row: the pinned geometry has the rounding of these sums.
    let mut y = y;
    page.row_rails.extend((r0..=r1).map(|row| {
        y += heights.of(row);
        y
    }));
    let shown = &*page;
    let (c0, c1) = (shown.first_col, shown.first_col + shown.col_rails.len() as u32 - 2);
    let x = |col: u32| shown.col_rails[(col - c0) as usize];
    let across = |first: u32, last: u32| (x(first), x(last + 1));

    // What is hidden, by a flag or by a height of 0, is not on the page: it draws
    // nothing and is in the way of no text.
    let cell = |(row, col): (u32, u32), cell: Option<&CellModel>, table: Option<u16>, look: Rc<CellFormat>, visual: Option<Box<Visual>>, (x0, x1): (f64, f64), y: f64, h: f64| {
        (x1 > x0 && h > 0.0).then(|| PageCell {
            x: x0,
            y,
            w: x1 - x0,
            h,
            text: cell.map_or(CellText::None, |cell| cell.text_in(&look, &shown.formats)),
            text_w: x1 - x0,
            value: cell.map_or(CellValue::Empty, |cell| cell.value.clone()),
            look,
            visual,
            sign: table.and_then(|table| shown.tables.sign(table, (row, col), paper)),
            ref_a1: format!("{}{row}", col_letters(col)),
            merged: None,
        })
    };
    // Where a region begins and ends across, its top, and its height.
    let region_box = |region: &MergeRegion| {
        let (row, col) = region.first();
        let (top, last) = if paper { (row.max(r0), region.max_row.min(r1)) } else { (row, region.max_row) };
        let y = match top.checked_sub(r0) {
            Some(place) => shown.row_rails[place as usize],
            None => shown.row_rails[0] - heights.between(top, r0),
        };
        (across(col.max(c0), region.max_col.min(c1)), y, heights.between(top, last + 1))
    };
    let begins_before = |region: &MergeRegion| region.min_row < r0 || region.min_col < c0;
    let region_cell = |region: &MergeRegion, looks: &mut Looks, rules: &mut RuleWalk| {
        let (row, col) = region.first();
        let cells = written(row_at(row));
        let first = cells.get(cells.partition_point(|cell| cell.col < col)).filter(|cell| cell.col == col);
        let (format, _) = format_at(row_at(row), &shown.columns, &shown.formats, col);
        let Ruled { looks: ruled, visual } = rules.shown_at((row, col));
        let table = shown.tables.at(row, col);
        let look = looks.of(format, table, &ruled, (row, col));
        let (place, y, h) = region_box(region);
        let outline = Outline::of(region, shown, &row_at, &look.ruled_lines(shown.formats.get(format)));
        let mut whole = cell((row, col), first, table, look, visual, place, y, h)?;
        if paper && begins_before(region) {
            whole.text = CellText::None;
            whole.visual = None;
            whole.sign = None;
        }
        whole.merged = Some(Box::new(outline));
        Some(whole)
    };

    let regions = merges.within((r0, r1), (c0, c1));
    let mut walk = Walk::new(regions.clone());
    let mut starts = regions.iter().peekable();
    let mut blanks = Blanks::new(&shown.columns, &shown.formats, (c0, c1));
    let mut cells: Vec<PageCell> = Vec::new();
    let mut looks = Looks::new(&shown.formats, &shown.tables, &shown.rules);
    let at_hand = |row| row_at(row);
    let reads = Reads::new(shown.rules.sheet, &at_hand, book, shown.formats.date1904);
    let mut rules = shown.rules.walk((r0, r1), (c0, c1), &reads);
    let mut places = vec![Place::Free(None); (c1 + 1 - c0) as usize];
    for (place, &number) in shown.row_numbers.iter().enumerate() {
        places.fill(Place::Free(None));
        let mut in_table = false;
        for (table, (first, last)) in shown.tables.over_row(number, (c0, c1)) {
            places[(first - c0) as usize..=(last - c0) as usize].fill(Place::Free(Some(table)));
            in_table = true;
        }
        for region in walk.over_row(number) {
            places[(region.min_col.max(c0) - c0) as usize..=(region.max_col.min(c1) - c0) as usize].fill(Place::Taken);
        }
        rules.go_to(number);
        let row = row_at(number);
        let (y, h) = (shown.row_rails[place], heights.of(number));
        for model in written(row).iter().filter(|cell| (c0..=c1).contains(&cell.col)) {
            while let Some(region) = starts.next_if(|region| region.first() <= (number, model.col)) {
                cells.extend(region_cell(region, &mut looks, &mut rules));
            }
            if let Place::Free(table) = places[(model.col - c0) as usize] {
                let Ruled { looks: ruled, visual } = rules.shown(model.col).0;
                let look = looks.of(model.format, table, &ruled, (number, model.col));
                let mut cell = cell((number, model.col), Some(model), table, look, visual, across(model.col, model.col), y, h);
                if let (Some(cell), Some(last)) = (&mut cell, row.and_then(|row| row.last_of_run(model.col))) {
                    let free = (model.col + 1..=last.min(c1)).take_while(|&col| places[(col - c0) as usize] != Place::Taken).count();
                    cell.text_w = x(model.col + 1 + free as u32) - cell.x;
                }
                cells.extend(cell);
            }
        }
        while let Some(region) = starts.next_if(|region| region.min_row <= number) {
            cells.extend(region_cell(region, &mut looks, &mut rules));
        }
        if in_table || rules.has_any() || blanks.show(row) {
            for model in written(row).iter().filter(|cell| (c0..=c1).contains(&cell.col)) {
                places[(model.col - c0) as usize] = Place::Taken;
            }
            blanks.add(place, row, &places, &rules);
        }
    }
    // On the grid a region shows as a whole, also where its first cell is above the window.
    let around = regions.iter().filter(|region| !paper && begins_before(region)).map(MergeRegion::first);
    let spark_box = |(row, col): (u32, u32)| {
        let ((x0, x1), y, h) = match merges.at(row, col) {
            None => (across(col, col), shown.row_rails[(row - r0) as usize], heights.of(row)),
            Some(region) if region.first() == (row, col) => region_box(&region),
            Some(_) => return None,
        };
        (x1 > x0 && h > 0.0).then_some((x0, y, x1 - x0, h))
    };
    let spark_boxes = shown.sparks.boxes((r0, r1), (c0, c1), around, spark_box, book);
    let blanks = blanks.found();
    (page.cells, page.blanks, page.spark_boxes) = (cells, blanks, spark_boxes);
}

/// One sheet's contiguous run of pages in the flat streamed page vec.
/// `first_page` is the index of the sheet's first page; `page_count` the number
/// of pages it owns. Drives the viewer's sheet-tab strip.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetSpan {
    pub(crate) name: Rc<str>,
    pub(crate) first_page: usize,
    pub(crate) page_count: usize,
}

/// Run-length group a flat page vec by `sheet_name` into per-sheet spans.
/// Pages stream in document order, sheets back-to-back (`paginate_all` extends
/// per sheet, no interleaving), so consecutive-run grouping is exact. Empty
/// sheets produce zero pages and never appear here. Pure (no wasm/web-sys) so
/// the grouping is natively unit-testable; the lib.rs `sheetInfo` facade reuses
/// this exact logic over the shared `sml_pages`.
pub(crate) fn sheet_spans(pages: &[SheetPage]) -> Vec<SheetSpan> {
    let mut out: Vec<SheetSpan> = Vec::new();
    let mut i = 0usize;
    while i < pages.len() {
        let name = &pages[i].sheet_name;
        let first = i;
        while i < pages.len() && &pages[i].sheet_name == name {
            i += 1;
        }
        out.push(SheetSpan {
            name: name.clone(),
            first_page: first,
            page_count: i - first,
        });
    }
    out
}

/// Deterministic FNV-1a geometry hash over a sheet's pages: every rail and every
/// cell box (rounded to 0.01px) plus the cell text. Mirrors the oracle
/// geometry-hash precedent so a pinned baseline catches sub-pixel drift.
pub(crate) fn geometry_hash(pages: &[SheetPage]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut h = FNV_OFFSET;
    let byte = |h: &mut u64, b: u8| {
        *h ^= b as u64;
        *h = h.wrapping_mul(FNV_PRIME);
    };
    let feed_f = |h: &mut u64, v: f64| {
        // Round to 0.01px and hash the integer hundredths (stable across runs).
        let q = (v * 100.0).round() as i64;
        for b in q.to_le_bytes() {
            byte(h, b);
        }
    };
    let feed_s = |h: &mut u64, s: &str| {
        for b in s.as_bytes() {
            byte(h, *b);
        }
        byte(h, 0);
    };
    for (pi, p) in pages.iter().enumerate() {
        feed_f(&mut h, pi as f64);
        feed_s(&mut h, &p.sheet_name);
        byte(&mut h, p.view.grid_lines as u8);
        // Gutter label fields: the page's first column number and its
        // per-band row numbers, so a label-geometry change re-pins the baseline.
        feed_f(&mut h, p.first_col as f64);
        byte(&mut h, b'R');
        for rn in &p.row_numbers {
            feed_f(&mut h, *rn as f64);
        }
        byte(&mut h, b'|');
        for r in &p.col_rails {
            feed_f(&mut h, *r);
        }
        byte(&mut h, b'|');
        for r in &p.row_rails {
            feed_f(&mut h, *r);
        }
        byte(&mut h, b'|');
        for c in &p.cells {
            feed_f(&mut h, c.x);
            feed_f(&mut h, c.y);
            feed_f(&mut h, c.w);
            feed_f(&mut h, c.h);
            byte(&mut h, c.value.side() as u8);
            byte(&mut h, c.merged.is_some() as u8);
            feed_s(&mut h, &c.text.get());
            // Fold the cell's look so a change of it is caught by the pinned
            // geometry hash (fill/border/font/numfmt drift).
            c.look.hash_into(&byte, &feed_f, &feed_s, &mut h);
            if let Some(visual) = &c.visual {
                feed_s(&mut h, &format!("{visual:?}"));
            }
            if let Some(sign) = &c.sign {
                feed_s(&mut h, &format!("{sign:?}"));
            }
        }
        // Fold merged regions (§18.3.1.55) once more, with the edges around them.
        byte(&mut h, b'M');
        for (m, outline) in p.cells.iter().filter_map(|c| Some((c, c.merged.as_ref()?))) {
            feed_f(&mut h, m.x);
            feed_f(&mut h, m.y);
            feed_f(&mut h, m.w);
            feed_f(&mut h, m.h);
            for side in 0..4 {
                for stretch in if side < 2 { &outline.down } else { &outline.across } {
                    let Some(edge) = stretch.edge(side) else { continue };
                    byte(&mut h, side as u8);
                    feed_f(&mut h, stretch.from);
                    feed_f(&mut h, stretch.to);
                    feed_f(&mut h, edge.width_px);
                    feed_s(&mut h, &edge.color);
                }
            }
        }
        // Fold the frames of what is drawn so anchor drift is caught: here the
        // pictures, and the charts and shapes further down. GUARDED on non-empty:
        // pages without one kind hash as if it did not exist, keeping the pinned
        // baselines (oracle + renderer) valid.
        let objects = |h: &mut u64, tag: u8| {
            let mut first = true;
            for object in p.objects.iter() {
                let key = match (tag, &object.what) {
                    (b'I', Placed::Picture { key, .. }) | (b'C', Placed::Chart(key)) => key.as_str(),
                    (b'S', Placed::Shape(_)) => "",
                    _ => continue,
                };
                if std::mem::take(&mut first) {
                    byte(h, tag);
                }
                let (x, y, width, height) = object.frame;
                [x, y, width, height].into_iter().for_each(|px| feed_f(h, px));
                feed_s(h, key);
            }
        };
        objects(&mut h, b'I');
        // Fold the cells that are not written and what they look like, with the
        // same non-empty guard.
        let mut looks = Looks::new(&p.formats, &p.tables, &p.rules);
        for b in &p.blanks {
            byte(&mut h, b'B');
            feed_f(&mut h, b.rows.0 as f64);
            feed_f(&mut h, b.rows.1 as f64);
            let mut stretches = Vec::new();
            b.stretches(p, 0..usize::MAX, 0..usize::MAX, &mut looks, &mut stretches);
            for (cols, _, look) in stretches {
                feed_f(&mut h, f64::from(p.first_col) + cols.start as f64);
                feed_f(&mut h, f64::from(p.first_col) + cols.end as f64 - 1.0);
                look.hash_into(&byte, &feed_f, &feed_s, &mut h);
            }
        }
        objects(&mut h, b'C');
        objects(&mut h, b'S');
        for (at, part) in &p.titles {
            byte(&mut h, b'T');
            feed_f(&mut h, at.0);
            feed_f(&mut h, at.1);
            feed_f(&mut h, geometry_hash(std::slice::from_ref(part)) as f64);
        }
        byte(&mut h, b'\n');
    }
    h
}

/// Header-gutter dimensions for a page: `(row_gutter_w, col_gutter_h)`
/// in px. The LEFT gutter holds row numbers; its width grows with the digit
/// count of the largest row number on the page so 1_000_000 never clips. The
/// TOP gutter holds A/B/C column letters at a fixed Excel-like height. Pure
/// (no web-sys) so BOTH `render::paint_sheet_page` and `SmlRenderer::cell_at`
/// derive the same origin shift from the borrowed page — there is exactly one
/// place the gutter geometry is defined. A chart sheet has none.
pub(crate) fn gutter_dims(page: &SheetPage) -> (f64, f64) {
    gutters(page.view.headings, page.row_numbers.iter().copied().max().unwrap_or(1))
}

/// Those of rows up to `max_row`, if there are headings.
pub(super) fn gutters(headings: bool, max_row: u32) -> (f64, f64) {
    if headings { (row_gutter_width_for_max_row(max_row), COL_GUTTER_H) } else { (0.0, 0.0) }
}

/// Fixed TOP gutter height (column-letter band) in px (Excel-like at 96dpi).
/// MINIMAL: hugs the 11px label with ~1px each side — no dead vertical space
/// (it scales with the cells under zoom, so every excess px is amplified).
/// ([`super::index::IndexGeom::gutters`] has the bands of the grid.)
pub(crate) const COL_GUTTER_H: f64 = 13.0;

/// LEFT (row-number) gutter width in px for a given largest row number: grows
/// with the digit count so 1_000_000 never clips. Shared by both
/// `gutter_dims` (paint + cellAt, per-page max row) and `paginate`'s column-band
/// width budget (the gutter consumes page width; computed once from the sheet's
/// max_row so every band's usable width is consistent). Single source of
/// truth: change the formula here and both call sites follow. MINIMAL: just the
/// 11px digits (~6.5px each) + a 4px total margin — no dead horizontal space.
pub(crate) fn row_gutter_width_for_max_row(max_row: u32) -> f64 {
    let digits = max_row.max(1).to_string().len() as f64;
    (4.0 + digits * 6.5).max(16.0)
}

/// 1-based column number → A1 letters (inverse of `model::parse_a1`'s column).
pub(crate) fn col_letters(mut n: u32) -> String {
    let mut s = String::new();
    while n > 0 {
        let r = ((n - 1) % 26) as u8;
        s.insert(0, (b'A' + r) as char);
        n = (n - 1) / 26;
    }
    s
}

/// Build ONE unbounded page spanning the whole sheet — the continuous
/// (virtual-scroll) grid view's geometry. Same code path as print pagination
/// with an effectively-infinite page box, so rails/cells/gutter data
/// are identical to the paged view's first band, just never split.
pub(crate) fn continuous_page(model: &super::model::SheetModel) -> Option<SheetPage> {
    paginate(model, PageBox { width: 1.0e12, height: 1.0e12 }, &()).into_iter().next()
}

/// Index range of the row or column bands intersecting the window `[y0, y1)`
/// (content-local px). Bands are the gaps between `rails`.
pub(crate) fn visible_bands(rails: &[f64], y0: f64, y1: f64) -> (usize, usize) {
    if rails.len() < 2 {
        return (0, 0);
    }
    // First band whose bottom rail is past y0; last band whose top rail is before y1.
    let start = rails.partition_point(|&r| r <= y0).saturating_sub(1);
    let end = rails.partition_point(|&r| r < y1).min(rails.len() - 1);
    (start.min(end), end)
}

/// The cells that show between the heights `y0` and `y1` of the page. A merged
/// region can begin far above them, so they have no place of their own in the list.
pub(crate) fn visible_cells(page: &SheetPage, y0: f64, y1: f64) -> Vec<&PageCell> {
    page.cells.iter().filter(|c| c.y < y1 && c.y + c.h > y0).collect()
}
