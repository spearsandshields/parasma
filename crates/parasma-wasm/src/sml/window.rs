//! Grid v2 — window materialization + the chunk LRU (the row-content half of
//! the lazy model; [`super::index`] is the geometry half).
//!
//! The painter never sees the whole sheet again: when it needs rows `[a, b]`,
//! the [`super::index::SheetIndex`] maps them to an exact byte span of the
//! retained worksheet XML, the span is wrapped in a **synthetic envelope**
//! (the sheet's OWN bytes up to the rows — original tags, prefixes and namespace
//! declarations — and the end tags to them) and parsed through the EXISTING fork
//! `parse_worksheet` (NO fork changes). The parsed rows build
//! [`RowData`]/[`CellModel`]s via the same [`super::model::build_rows`] the
//! eager path uses — the v1/v2 equivalence invariant holds by construction.
//!
//! Parsed slices are cached in an **LRU keyed `(sheet, chunk)`** with windows
//! rounded to fixed [`CHUNK_ROWS`]-row chunks so scrolling reuses chunks
//! instead of re-parsing per pixel. Chunk size is a TUNING KNOB:
//! 256 rows ≈ 4–8 viewport-heights of default rows — measured
//! sub-millisecond to parse on sparse sheets and low-single-digit ms on dense
//! ones, so a cold scroll stays far inside a 100 ms frame budget while
//! one chunk usually covers several frames of scrolling. Capacity
//! [`CHUNK_CAPACITY`] = 64 chunks ≈ "a few dozen"; eviction is
//! droppable-and-reparseable by construction.
//!
//! [`build_window_page`] then turns a row window + the closed-form
//! [`IndexGeom`] into a `SheetPage` whose rails/cells are — over the
//! FULL row range — **hash-identical** to v1's `continuous_page` (the pinned
//! oracles): within-window row heights accumulate SEQUENTIALLY (the exact FP
//! order `paginate`'s flush used), with only the window's BASE offset coming
//! from the closed-form `row_top` (full range: base = 0, bit-exact).
//!
//! Kill-the-void: rails may extend BEYOND the sheet extent — rows past
//! `geom.max_row` at the default height, columns past `geom.max_col` at their
//! `<col>`-run/default widths — so any window paints real grid, never void.
//!
//! Merged cells across a window/chunk boundary: a region whose
//! ANCHOR lies above the window still paints — the merge list is husk metadata,
//! the anchor row's chunk is fetched explicitly, and the region is emitted as one
//! cell of its full extent.

use std::collections::HashMap;
use std::rc::Rc;

use ooxml_sml::ext::{parse_worksheet, ResolvedSheet};

use super::format::CellFormats;
use super::grid::{fill_page, SheetPage, EMPTY_SHEET_DEFAULT_COLS, EMPTY_SHEET_DEFAULT_ROWS};
use super::index::{IndexGeom, SheetIndex};
use super::model::{build_rows, RowData, MAX_ADDRESSABLE_ROW};
use super::page_setup::OnPaper;
use super::reads::Book;
use super::text::CellString;

/// Rows per LRU chunk (the tuning knob — see the module header).
pub(crate) const CHUNK_ROWS: u32 = 256;
/// LRU capacity in chunks (global across sheets; "a few dozen per sheet").
pub(crate) const CHUNK_CAPACITY: usize = 64;

/// The 0-based chunk id of a 1-based row number.
pub(crate) fn chunk_of(row: u32) -> u32 {
    (row.max(1) - 1) / CHUNK_ROWS
}

/// First/last 1-based row of a chunk id.
pub(crate) fn chunk_rows(chunk: u32) -> (u32, u32) {
    let r0 = chunk * CHUNK_ROWS + 1;
    (r0, r0 + CHUNK_ROWS - 1)
}

// ─── the chunk LRU ────────────────────────────────────────────────────────────

/// LRU of materialized row chunks keyed `(sheet, chunk)`. Values
/// are `Rc` so a window can hold chunks across an eviction. Touch order is a
/// plain vec (capacity is small; O(cap) touch is noise next to a parse).
pub(crate) struct ChunkStore {
    map: HashMap<(usize, u32), Rc<Vec<RowData>>>,
    order: Vec<(usize, u32)>,
    cap: usize,
}

impl ChunkStore {
    pub(crate) fn new(cap: usize) -> Self {
        ChunkStore { map: HashMap::new(), order: Vec::new(), cap }
    }

    /// Cached chunk or `build()` + insert (evicting the least-recently-used
    /// entry past capacity). Empty chunks are cached too — scrolling the void
    /// must not re-scan the index per frame.
    pub(crate) fn get_or_build(
        &mut self,
        key: (usize, u32),
        build: impl FnOnce() -> Vec<RowData>,
    ) -> Rc<Vec<RowData>> {
        if let Some(v) = self.map.get(&key) {
            let v = v.clone();
            if let Some(pos) = self.order.iter().position(|k| *k == key) {
                self.order.remove(pos);
            }
            self.order.push(key);
            return v;
        }
        let v = Rc::new(build());
        self.map.insert(key, v.clone());
        self.order.push(key);
        while self.order.len() > self.cap {
            let old = self.order.remove(0);
            self.map.remove(&old);
        }
        v
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, key: (usize, u32)) -> bool {
        self.map.contains_key(&key)
    }
}

// ─── the synthetic-envelope slice parse ──────────────────────────────────────

/// Materialize rows `[r0, r1]` of an indexed sheet: index → byte span →
/// synthetic envelope → the EXISTING fork `parse_worksheet` → the SAME
/// `build_rows` the eager model used. One that does not parse yields no rows
/// (render-tolerant: the frame phase already painted the grid).
pub(crate) fn parse_rows_window(
    index: &SheetIndex,
    r0: u32,
    r1: u32,
    shared_strings: &[CellString],
    formats: &CellFormats,
) -> Vec<RowData> {
    let (lo, hi) = index.entry_range(r0, r1);
    if lo >= hi {
        return Vec::new();
    }
    let Ok(worksheet) = parse_worksheet(&index.envelope(lo, hi)) else { return Vec::new() };
    // It would keep a copy of the strings; `build_rows` looks them up instead.
    let rs = ResolvedSheet::new(index.name.to_string(), worksheet, Vec::new());
    build_rows(&rs, shared_strings, formats, &index.col_runs)
}

// ─── a window's row view over fetched chunks ─────────────────────────────────

/// Row lookup over the chunks a window fetched (plus any merge-anchor chunks).
/// Chunks are few per window; lookup is a linear chunk scan + binary search.
pub(crate) struct RowsView {
    chunks: Vec<Rc<Vec<RowData>>>,
}

impl RowsView {
    pub(crate) fn new(chunks: Vec<Rc<Vec<RowData>>>) -> Self {
        RowsView { chunks }
    }

    pub(crate) fn lookup(&self, row: u32) -> Option<&RowData> {
        for c in &self.chunks {
            let i = c.partition_point(|r| r.row < row);
            if i < c.len() && c[i].row == row {
                return Some(&c[i]);
            }
        }
        None
    }
}

// ─── the windowed SheetPage builder ──────────────────────────────────────────

/// Inputs for one window build. `r1` may exceed `geom.max_row` (and
/// `extend_to_x` may exceed `geom.content_w`) — the kill-the-void extension:
/// rails continue at default height / `<col>`-run widths, cells stay absent.
pub(crate) struct WindowSpec<'a> {
    pub(crate) index: &'a SheetIndex,
    pub(crate) geom: &'a IndexGeom,
    pub(crate) mdw: f64,
    pub(crate) rows: &'a RowsView,
    pub(crate) book: &'a dyn Book,
    /// The workbook's formats, which the cells name.
    pub(crate) formats: &'a Rc<CellFormats>,
    /// First/last (inclusive) row to emit rails for.
    pub(crate) r0: u32,
    pub(crate) r1: u32,
    /// Extend the column rails (void columns) until the right edge reaches at
    /// least this content-x (0.0 → no extension).
    pub(crate) extend_to_x: f64,
}

/// Build one windowed `SheetPage` whose geometry — over the FULL row range with
/// no void extension — is hash-identical to v1's `continuous_page` (the v1/v2
/// equivalence invariant; see the module header for the FP discipline).
pub(crate) fn build_window_page(w: &WindowSpec) -> SheetPage {
    let geom = w.geom;
    let index = w.index;
    let (min_col, max_col) = (geom.min_col, geom.max_col);

    // Column rails: the geom's flat rails + the kill-the-void extension.
    let mut col_x: Vec<f64> = geom.col_rails().to_vec();
    let mut ext_max_col = max_col;
    while *col_x.last().unwrap() < w.extend_to_x && ext_max_col < 16_384 {
        ext_max_col += 1;
        // Hidden columns extend at 0px (col_px), same as the geom rails.
        let cw = index.col_px(ext_max_col, w.mdw);
        col_x.push(col_x.last().unwrap() + cw);
    }

    let mut page = SheetPage {
        sheet_name: index.name.clone(),
        content_w: geom.content_w.max(w.extend_to_x.min(1e15)),
        texts_end: geom.content_w.max(w.extend_to_x.min(1e15)),
        col_rails: col_x,
        row_rails: Vec::new(),
        cells: Vec::new(),
        blanks: Vec::new(),
        columns: index.col_runs.clone(),
        formats: w.formats.clone(),
        tables: index.tables.clone(),
        rules: index.rules.clone(),
        sparks: index.sparks.clone(),
        spark_boxes: Vec::new(),
        filters: index.filters.clone(),
        notes: index.notes.clone(),
        view: index.view,
        content_h: geom.content_h,
        first_col: min_col,
        row_numbers: Vec::new(),
        // Off the closed-form geom (the painter culls to the visible window itself).
        objects: geom.objects.clone(),
        titles: Vec::new(),
        own_at: (0.0, 0.0),
        heads: Default::default(),
        on_paper: OnPaper::new(&index.prints.setup),
    };
    // Base offset closed-form (full range: row_top(min_row) == 0, bit-exact);
    // within-window heights accumulate sequentially (flush's FP order).
    fill_page(&mut page, (w.r0, w.r1), geom.row_top(w.r0), &geom.heights, &index.merges, false, |r| w.rows.lookup(r), w.book);
    // Full content extents (incl. any void extension) — the painter's
    // spill-clip horizon and edge clamps; NOT part of the geometry hash.
    page.content_h = page.content_h.max(page.row_rails.last().copied().unwrap_or(0.0));
    page
}

// ─── print clip: the value-bearing range ─────────────────────────────────────

/// The PRINT-mode pagination range (the default, with no toggle):
/// the v1 used range CLIPPED to the value-bearing extent — cells that show ∪
/// custom-height rows ∪ merge regions ∪ sparklines (drawings extend inside `paginate`
/// itself, exactly as v1). The top-left is where the first of them is, though the pages
/// begin at A1; only trailing void is clipped. Dimension-distrust: content
/// beyond the explicit-row range (r-less tails) EXTENDS the range — an
/// understating stamp never cuts content. A sheet with present-but-valueless
/// rows clips to a default blank grid; a fully-empty sheet returns `None`
/// (paginate's empty-sheet synthesis). Declared: a table (§18.5.1.2) extends the range only
/// as far as the file has cells, so on paper its rows after them are not there. A rule (§18.3.1.10) that
/// empty cells meet does not extend it.
pub(crate) fn print_range(index: &SheetIndex) -> Option<(u32, u32, u32, u32)> {
    // A sheet with a sparkline and no row at all prints that cell.
    let v1 = index.used_range_v1.or_else(|| index.sparks.cells().next().map(|(row, col)| (row, col, row, col)))?;

    // Value-bearing row/col bounds: cells that show, @ht rows, merges, sparklines.
    let mut rows_b: Option<(u32, u32)> = None;
    let mut cols_b: Option<(u32, u32)> = None;
    let mut fold_rows = |a: u32, b: u32| {
        rows_b = Some(match rows_b {
            None => (a, b),
            Some((lo, hi)) => (lo.min(a), hi.max(b)),
        });
    };
    let mut fold_cols = |a: u32, b: u32| {
        cols_b = Some(match cols_b {
            None => (a, b),
            Some((lo, hi)) => (lo.min(a), hi.max(b)),
        });
    };
    if let Some((row, col)) = index.last_shown {
        fold_rows(row, row);
        fold_cols(col, col);
    }
    // The empty cells of a table show its style, as far as the file has any.
    if let Some((.., last_row, last_col)) = index.content_bounds {
        for area in index.tables.areas().filter(|area| area.min_row <= last_row && area.min_col <= last_col) {
            fold_rows(area.min_row, area.max_row.min(last_row));
            fold_cols(area.min_col, area.max_col.min(last_col));
        }
    }
    // A custom-height row is the ONE fold whose row number comes straight
    // off the scan rather than out of an already-bounded range, so an
    // unaddressable `<row r="4000000000" ht="20"/>` would re-inflate `max_row`
    // here (`paginate` then walks four billion rows). Such a row is DROPPED —
    // the same direction `SheetIndex::build` and `build_rows` take, so the three
    // never disagree. Snapping it to the last grid row instead would inflate the
    // print range all the way to 1 048 576, i.e. invent the pagination the drop
    // exists to avoid. See `model::MAX_ADDRESSABLE_ROW`.
    for e in index.rows.iter().filter(|e| e.ht_pt.is_some() && e.row <= MAX_ADDRESSABLE_ROW) {
        fold_rows(e.row, e.row);
    }
    for m in index.merges.iter() {
        fold_rows(m.min_row, m.max_row);
        fold_cols(m.min_col, m.max_col);
    }
    for (row, col) in index.sparks.cells() {
        fold_rows(row, row);
        fold_cols(col, col);
    }

    // Nothing value-bearing: a default blank grid anchored at v1's corner, no larger than what
    // the file has.
    let (vr0, vr1) = rows_b
        .unwrap_or((v1.0, v1.2.min(v1.0 + EMPTY_SHEET_DEFAULT_ROWS - 1)));
    let (vc0, vc1) = cols_b.unwrap_or((1, if v1.3 == 0 { EMPTY_SHEET_DEFAULT_COLS } else { v1.3.min(EMPTY_SHEET_DEFAULT_COLS) }));

    let min_row = v1.0.min(vr0);
    let max_row = vr1.max(min_row);
    // v1 col bounds are cell-derived (may be degenerate MAX/0 on cell-less
    // sheets); the value bounds subsume them, healing the degenerate case.
    let min_col = if v1.1 == u32::MAX { vc0 } else { v1.1.min(vc0) };
    let max_col = vc1.max(min_col);
    Some((min_row, min_col, max_row, max_col))
}
