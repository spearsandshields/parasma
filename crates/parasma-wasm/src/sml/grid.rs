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
use crate::engine::images::PictureStyle;
use crate::engine::transform::{Transform, Xywh};
use crate::engine::units::emu_to_px;

use super::blank::{format_at, written, Blank, Blanks, Place};
use super::drawings::SheetDrawing;
use super::filter::Filters;
use super::format::{CellFormat, CellFormats};
use super::heights::RowHeights;
use super::look::Looks;
use super::merges::{MergeRegion, Merges, Outline, Walk};
use super::model::{col_run, CellModel, CellText, CellValue, ColRun, ColWidth, RowData, SheetModel, ViewFlags};
use super::reads::{Book, Reads};
use super::rules::{Ruled, RuleWalk, Rules, Visual};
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

/// One anchored picture projected onto a page, in page-local pixels.
/// The box may overhang the page edges (an image spanning a page break keeps
/// its full box on every page it intersects, offset negative/oversized); the
/// painter clips to the page content rect. `key` addresses the shared
/// `image_bitmaps` map (`sml::{sheetIdx}::{relId}`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageImage {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
    pub(crate) key: String,
    /// A picture's crop, opacity, outline and transform, `None` for one with
    /// none of them (and for a chart).
    pub(crate) style: Option<Box<PictureStyle>>,
}

impl PageImage {
    /// Where drawing `d` lies on the sheet, given the leading edge of each
    /// 1-based column (`col_left`) and row (`row_top`). xdr anchors are
    /// 0-based, so `from.col + 1` is the 1-based column the picture starts
    /// in. twoCellAnchor size comes from the to-rail (from→to span);
    /// oneCellAnchor (and a degenerate to-rail) uses the EMU extent.
    ///
    /// The picture's frame is that anchor box, unless the picture turns
    /// between 45° and 135°, or 225° and 315°: the anchor then holds the
    /// frame turned a quarter, so the frame is the anchor box stood on end
    /// about its centre. Declared, not measured: no file in the corpus holds
    /// a turned Excel picture, and the quarter-turned anchor is Office's
    /// convention for shapes turned near a quarter, assumed for pictures.
    pub(crate) fn anchored(d: &SheetDrawing, col_left: impl Fn(u32) -> f64, row_top: impl Fn(u32) -> f64) -> Option<Self> {
        let x0 = col_left(d.from.col + 1) + emu_to_px(d.from.col_off_emu);
        let y0 = row_top(d.from.row + 1) + emu_to_px(d.from.row_off_emu);
        let from_to = d.to.map(|t| {
            (
                col_left(t.col + 1) + emu_to_px(t.col_off_emu) - x0,
                row_top(t.row + 1) + emu_to_px(t.row_off_emu) - y0,
            )
        });
        let (w, h) = match from_to {
            Some((w, h)) if w > 0.0 && h > 0.0 => (w, h),
            _ => {
                let (cx, cy) = d.ext_emu?;
                (emu_to_px(cx), emu_to_px(cy))
            }
        };
        let on_end = Transform::of_style(d.style.as_deref()).on_end();
        let (x, y, w, h) = if on_end { (x0 + (w - h) / 2.0, y0 + (h - w) / 2.0, h, w) } else { (x0, y0, w, h) };
        Some(PageImage { x, y, w, h, key: d.image_key.clone(), style: d.style.clone() })
    }

    /// The upright box the picture covers once it turns: its frame when it
    /// does not.
    pub(crate) fn bounds(&self) -> Xywh {
        Transform::of_style(self.style.as_deref()).bounds((self.x, self.y, self.w, self.h))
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
    /// Its filters, whose buttons the painter draws. Paper has none.
    pub(crate) filters: Rc<Filters>,
    pub(crate) view: ViewFlags,
    /// Total content width / height used on this page (px).
    pub(crate) content_w: f64,
    pub(crate) content_h: f64,
    /// 1-based column number of the page's FIRST column rail (header gutters).
    /// Under wide-sheet column tiling this is the band's start column (the
    /// used range's `min_col` for the first band). The painter
    /// derives each column-letter label as `col_letters(first_col + k)` for the
    /// k-th rail span.
    pub(crate) first_col: u32,
    /// 1-based row number for each row band on the page (header gutters), parallel
    /// to the gaps between `row_rails` (one entry per band, so `row_numbers.len()
    /// == row_rails.len() - 1`). The painter draws these in the left gutter.
    pub(crate) row_numbers: Vec<u32>,
    /// Anchored pictures intersecting this page, in page-local px. The
    /// painter draws them LAST (Excel's drawing layer floats above the grid).
    pub(crate) images: Vec<PageImage>,
    /// Anchored CHARTS intersecting this page, in page-local px (embedded
    /// charts). Same box math as `images` (`key` = the chart key into the
    /// Viewer's shared `chart_xml`); painted in the same drawing layer but via
    /// the SHARED `crate::chart::render_chart`.
    pub(crate) charts: Vec<PageImage>,
}

/// Print-page box the sheet paginates into (the shared print-page geometry the
/// Viewer will reuse). Page-local origin is the top-left of the content area.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageBox {
    // `width` drives column-band tiling: the usable width per page is
    // `width - row_gutter`, and a sheet wider than that splits into bands emitted
    // downThenOver (§18.3.1.63). `height` drives row pagination.
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl Default for PageBox {
    /// US Letter at 96 DPI (816×1056 px) — the default WML page box; SML reuses
    /// it as the print-page (per-sheet page sizing is not implemented).
    fn default() -> Self {
        PageBox { width: 816.0, height: 1056.0 }
    }
}

/// One column band of a wide sheet (column tiling): a contiguous run of
/// columns `band_min_col..=band_max_col` that fits one print-page width, with
/// band-LOCAL x rails restarting at 0 (so each band paints from its own left
/// edge). `plan_pages` walks the used range greedily filling bands to the
/// usable page width, then emits all row-chunks of one band before the next
/// (downThenOver, §18.3.1.63 default).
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
}

/// Greedily split `min_col..=max_col` into column bands that each fit the usable
/// page width. Mirrors the row loop's single-oversized guard: a column
/// wider than the whole usable width still gets its own band rather than
/// producing a zero-column band. `usable_w` is the page content width after the
/// row gutter is reserved (gutters consume width); margins are an origin shift
/// applied at paint time, so — exactly like the height path which uses the bare
/// `PageBox.height` — they are NOT subtracted here. `col_px` is the §18.3.1.13
/// pixel width of a 1-based column ([`col_px`]).
fn split_col_bands(col_px: &dyn Fn(u32) -> f64, min_col: u32, max_col: u32, usable_w: f64) -> Vec<ColBand> {
    let mut bands: Vec<ColBand> = Vec::new();
    let mut band_min = min_col;
    let mut col_x: Vec<f64> = vec![0.0];
    let mut x = 0.0;
    for c in min_col..=max_col {
        let cw = col_px(c);
        // Start a new band when adding this column would overflow the usable
        // width AND the band already holds at least one column (a single
        // oversized column still gets its own band — the row-loop guard).
        if c > band_min && x + cw > usable_w {
            bands.push(ColBand {
                min_col: band_min,
                max_col: c - 1,
                col_x: col_x.clone(),
                content_w: x,
                x0: 0.0,
            });
            band_min = c;
            col_x = vec![0.0];
            x = 0.0;
        }
        x += cw;
        col_x.push(x);
    }
    bands.push(ColBand { min_col: band_min, max_col, col_x, content_w: x, x0: 0.0 });
    bands
}

/// Lay a sheet out into print pages.
///
/// Splits the used range (§18.3.1.35) into column BANDS that each fit one
/// print-page width (tiling), then walks each band column-by-column for x
/// rails and row-by-row for y rails, paginating whenever the next row would
/// overflow the page height. Page order is downThenOver (§18.3.1.63
/// `pageSetup@pageOrder`, ST_PageOrder §18.18.51, DEFAULT): ALL row-chunks of
/// band 1 (top-to-bottom) precede band 2's, etc. `pageOrder` itself is fixed to
/// the default for v1 (no `pageSetup` parse). Missing rows/cells are EMPTY — they
/// still occupy a default-height rail so the grid stays aligned (a sparse sheet
/// is not a collapsed sheet), but only across the used range.
/// Synthesized used range for an EMPTY sheet: enough rows/columns to read
/// as a blank spreadsheet grid while fitting one default print page (10 default
/// 8-char columns ≈ 610px wide, 25 default 15pt rows ≈ 500px tall).
/// (`pub(crate)`: the Grid-v2 index synthesizes the SAME default range so its
/// closed-form extent matches `paginate`'s synthesis exactly.)
pub(crate) const EMPTY_SHEET_DEFAULT_ROWS: u32 = 25;
pub(crate) const EMPTY_SHEET_DEFAULT_COLS: u32 = 10;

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
            drawings: &model.drawings,
            charts: &model.charts,
            merges: model.merges.clone(),
            tables: model.tables.clone(),
            rules: model.rules.clone(),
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
    pub(crate) drawings: &'a [SheetDrawing],
    /// Anchored-chart placements (embedded charts) — same anchor geometry as
    /// `drawings`, kept separate so pages carry them as `SheetPage::charts`.
    pub(crate) charts: &'a [SheetDrawing],
    pub(crate) merges: Rc<Merges>,
    pub(crate) tables: Rc<Tables>,
    pub(crate) rules: Rc<Rules>,
}

/// The most pages a workbook is laid out into. Two cells in opposite corners of
/// a sheet are 27 million, each with a record here and one in the page around
/// the viewer. The grid shows the whole sheet either way. Declared: what would
/// print after the last of these pages is not to be seen as a page.
pub(crate) const MAX_PAGES: usize = 500_000;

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
    /// the same sequential height accumulation from the used range's first
    /// row).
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
    /// Absolute (content-space) anchored-picture boxes.
    pub(crate) abs_images: Vec<PageImage>,
    /// Absolute (content-space) anchored-CHART boxes (embedded charts).
    pub(crate) abs_charts: Vec<PageImage>,
    pub(crate) merges: Rc<Merges>,
    tables: Rc<Tables>,
    rules: Rc<Rules>,
    /// Band after band, each with the same [`Self::pages_per_band`] row ranges,
    /// and none after [`MAX_PAGES`].
    pub(crate) pages: Vec<PlanPage>,
    pages_per_band: usize,
}

impl SheetPlan {
    /// The page a cell prints on, `None` for a cell that is on none.
    pub(crate) fn page_of(&self, row: u32, col: u32) -> Option<usize> {
        let band = self.bands.partition_point(|b| b.max_col < col);
        let first_band = &self.pages[..self.pages_per_band.min(self.pages.len())];
        let page = band * self.pages_per_band + first_band.partition_point(|p| p.r1 < row);
        let pp = self.pages.get(page)?;
        (pp.band == band && (pp.r0..=pp.r1).contains(&row) && self.bands[band].min_col <= col).then_some(page)
    }

    /// A SKELETON `SheetPage` for streaming at load: correct identity
    /// (sheet name → `sheet_spans`), band geometry extents and flags, but NO
    /// rails/cells — those fill on first paint via `fill_plan_page`.
    pub(crate) fn skeleton_page(&self, page_no: usize) -> SheetPage {
        let pp = &self.pages[page_no];
        let band = &self.bands[pp.band];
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
            filters: Default::default(),
            view: self.view,
            content_w: band.content_w,
            content_h: pp.content_h,
            first_col: band.min_col,
            row_numbers: Vec::new(),
            images: Vec::new(),
            charts: Vec::new(),
        }
    }
}

/// Compute a sheet's pagination plan from metadata alone — the §18.3.1.63
/// downThenOver walk over NUMBERS, not cells. This is the load-bearing
/// extraction behind both [`paginate`] (eager, model-fed) and the lazy
/// path (index-fed): page row-ranges fall out of one sequential walk over the
/// row heights (default runs + `@ht` exceptions — the EXACT `used + h >
/// page.height` accumulation the original single-pass paginate ran, so
/// boundaries are bit-identical); column bands from the §18.3.1.13 col runs;
/// the drawing extension from the anchor metadata. No cell is touched.
pub(crate) fn plan_pages(input: PlanInput, page: PageBox) -> SheetPlan {
    // An EMPTY sheet (no populated rows → `dims` None, §18.3.1.35)
    // synthesizes a default used range instead of yielding zero pages. Zero
    // pages would mean the sheet never appeared in `sheet_spans` — its tab would
    // vanish (a blank sheet would read as "missing"). A blank default grid
    // gives the sheet a page + tab, matching Excel's empty-grid presentation.
    // `continuous_page` routes through here too, so the grid view gets the same
    // synthesized extent.
    let (min_row, min_col, mut max_row, mut max_col) = match input.dims {
        Some(d) => d,
        None => (1, 1, EMPTY_SHEET_DEFAULT_ROWS, EMPTY_SHEET_DEFAULT_COLS),
    };

    // ── Anchored pictures → absolute pixel boxes (§20.5.2.33/.24) ────────────
    // Grid-absolute coordinates: x=0 at min_col's left edge, y=0 at min_row's
    // top (the rails' origin). `col_left`/`row_top` give a 1-based column/row's
    // leading edge — columns/rows outside the used range fall back to the sheet
    // defaults, exactly like the band/rail walk below, so an anchor beyond the
    // data range still lands where Excel puts it.
    let col_px = input.col_px;
    let heights = &input.heights;
    let col_left = |c: u32| -> f64 {
        if c >= min_col {
            (min_col..c).map(col_px).sum()
        } else {
            -(c..min_col).map(col_px).sum::<f64>()
        }
    };
    let row_top = |r: u32| -> f64 {
        if r >= min_row {
            heights.between(min_row, r)
        } else {
            -heights.between(r, min_row)
        }
    };
    let to_box = |d: &SheetDrawing| PageImage::anchored(d, col_left, row_top);
    let abs_images: Vec<PageImage> = input.drawings.iter().filter_map(to_box).collect();
    // Anchored charts: the SAME box math (embedded charts share the picture
    // anchor geometry); kept separate so pages route them to the chart painter.
    let abs_charts: Vec<PageImage> = input.charts.iter().filter_map(to_box).collect();
    // Extend the used range so the grid (rails + pages) covers every picture
    // AND chart — Excel's grid extends past the data under a floating drawing.
    // Incremental right/bottom edges keep this O(extension), capped at the
    // sheet limits.
    {
        let mut right = col_left(max_col + 1);
        let mut bottom = row_top(max_row + 1);
        for im in abs_images.iter().chain(abs_charts.iter()) {
            let (x, y, w, h) = im.bounds();
            while right < x + w - 0.01 && max_col < 16_384 {
                max_col += 1;
                right += col_px(max_col);
            }
            while bottom < y + h - 0.01 && max_row < 1_048_576 {
                max_row += 1;
                bottom += heights.of(max_row);
            }
        }
    }

    // ── Column bands (§18.3.1.13 widths, page-width tiling) ──────────────────
    // The row gutter (left band, holds row numbers) consumes page width, so the
    // usable width for columns is the page width minus the gutter. The gutter
    // width depends only on the digit count of the largest row number, which is
    // page-independent (max_row across the sheet), so it is computed once here.
    let row_gutter_w = row_gutter_width_for_max_row(max_row);
    let usable_w = (page.width - row_gutter_w).max(1.0);
    let mut bands = split_col_bands(col_px, min_col, max_col, usable_w);
    for band in &mut bands {
        // The band's absolute left edge (picture re-basing): cumulative
        // width of the columns before the band's first column.
        band.x0 = col_left(band.min_col);
    }

    // ── The row walk (§18.3.1.63): page row-ranges from heights alone ────────
    // EXACT mirror of the original row loop: rows accumulate `used += h` and a
    // row that would overflow `page.height` (on a non-empty page) starts the
    // next page. The walk is over NUMBERS only — one pass, shared by every
    // band (heights are band-independent, so the ranges are too; the original
    // re-walked identically per band).
    let mut ranges: Vec<(u32, u32, f64, f64)> = Vec::new(); // (r0, r1, y0, content_h)
    {
        let mut start = min_row;
        let mut used = 0.0;
        let mut y_start = 0.0;
        // Running absolute y, which is `row_top(r)` at row r.
        let mut y_abs = 0.0;
        for (r, h) in (min_row..=max_row).zip(heights.from(min_row)) {
            // Paginate: if adding this row overflows the page (and the page
            // already has at least one row), close it first. A single oversized
            // row still gets its own page rather than looping forever.
            if r > start && used + h > page.height {
                ranges.push((start, r - 1, y_start, used));
                start = r;
                y_start = y_abs;
                used = 0.0;
            }
            used += h;
            y_abs += h;
        }
        if min_row <= max_row {
            ranges.push((start, max_row, y_start, used));
        }
    }

    // downThenOver (§18.3.1.63 default): ALL row-chunks of band 1
    // (top-to-bottom) precede band 2's, etc.
    let ranges = &ranges;
    let pages = (0..bands.len())
        .flat_map(|band| ranges.iter().map(move |&(r0, r1, y0, content_h)| PlanPage { band, r0, r1, y0, content_h }))
        .take(MAX_PAGES)
        .collect();

    SheetPlan {
        name: input.name,
        formats: input.formats,
        columns: input.columns,
        view: input.view,
        heights: input.heights,
        bands,
        abs_images,
        abs_charts,
        merges: input.merges,
        tables: input.tables,
        rules: input.rules,
        pages,
        pages_per_band: ranges.len(),
    }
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
    let mut page = plan.skeleton_page(page_no);
    page.col_rails = band.col_x.clone();
    fill_page(&mut page, (pp.r0, pp.r1), 0.0, &plan.heights, &plan.merges, true, row_at, book);

    // Anchored pictures intersecting THIS page: the page's absolute
    // window is [band.x0, band.x0+content_w) × [page_y0, page_y0+height);
    // an intersecting picture keeps its FULL box, re-based to page-local
    // coordinates (the painter clips at the page content rect, so a
    // picture spanning a page break shows its correct slice on each page).
    let page_y0 = pp.y0;
    let page_y1 = page_y0 + pp.content_h;
    let band_x1 = band.x0 + band.content_w;
    let clip_to_page = |abs: &[PageImage]| -> Vec<PageImage> {
        let mut out: Vec<PageImage> = Vec::new();
        for im in abs {
            let (x, y, w, h) = im.bounds();
            if x < band_x1 && x + w > band.x0 && y < page_y1 && y + h > page_y0 {
                out.push(PageImage {
                    x: im.x - band.x0,
                    y: im.y - page_y0,
                    w: im.w,
                    h: im.h,
                    key: im.key.clone(),
                    style: im.style.clone(),
                });
            }
        }
        out
    };
    page.images = clip_to_page(&plan.abs_images);
    // Anchored charts intersecting THIS page — the same re-basing as pictures.
    page.charts = clip_to_page(&plan.abs_charts);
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
/// Excel: the text, a data bar and an icon are only on the page with the first cell, set as
/// if the part there were all. The standard does not say what becomes of a region over two pages.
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
    let cell = |(row, col): (u32, u32), cell: Option<&CellModel>, look: Rc<CellFormat>, visual: Option<Box<Visual>>, (x0, x1): (f64, f64), y: f64, h: f64| {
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
            ref_a1: format!("{}{row}", col_letters(col)),
            merged: None,
        })
    };
    let region_cell = |region: &MergeRegion, looks: &mut Looks, rules: &mut RuleWalk| {
        let (row, col) = region.first();
        let cells = written(row_at(row));
        let first = cells.get(cells.partition_point(|cell| cell.col < col)).filter(|cell| cell.col == col);
        let (format, _) = format_at(row_at(row), &shown.columns, &shown.formats, col);
        let Ruled { looks: ruled, visual } = rules.shown_at((row, col));
        let look = looks.of(format, shown.tables.at(row, col), &ruled, (row, col));
        let (top, last) = if paper { (row.max(r0), region.max_row.min(r1)) } else { (row, region.max_row) };
        let y = match top.checked_sub(r0) {
            Some(place) => shown.row_rails[place as usize],
            None => shown.row_rails[0] - heights.between(top, r0),
        };
        let place = across(col.max(c0), region.max_col.min(c1));
        let outline = Outline::of(region, shown, &row_at, &look.ruled_lines(shown.formats.get(format)));
        let mut whole = cell((row, col), first, look, visual, place, y, heights.between(top, last + 1))?;
        if paper && (row < r0 || col < c0) {
            whole.text = CellText::None;
            whole.visual = None;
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
                let mut cell = cell((number, model.col), Some(model), look, visual, across(model.col, model.col), y, h);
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
    let blanks = blanks.found();
    (page.cells, page.blanks) = (cells, blanks);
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
        // Fold anchored-picture boxes so image-anchor drift is caught.
        // GUARDED on non-empty: pages without drawings hash as if pictures did
        // not exist, keeping drawing-free pinned baselines (oracle + renderer) valid.
        if !p.images.is_empty() {
            byte(&mut h, b'I');
            for im in &p.images {
                feed_f(&mut h, im.x);
                feed_f(&mut h, im.y);
                feed_f(&mut h, im.w);
                feed_f(&mut h, im.h);
                feed_s(&mut h, &im.key);
            }
        }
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
        // Fold anchored-CHART boxes (embedded charts) — same non-empty guard,
        // so chart-less pages hash exactly as before (pins stay valid).
        if !p.charts.is_empty() {
            byte(&mut h, b'C');
            for im in &p.charts {
                feed_f(&mut h, im.x);
                feed_f(&mut h, im.y);
                feed_f(&mut h, im.w);
                feed_f(&mut h, im.h);
                feed_s(&mut h, &im.key);
            }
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
/// place the gutter geometry is defined.
pub(crate) fn gutter_dims(page: &SheetPage) -> (f64, f64) {
    let max_row = page.row_numbers.iter().copied().max().unwrap_or(1);
    (row_gutter_width_for_max_row(max_row), COL_GUTTER_H)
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
