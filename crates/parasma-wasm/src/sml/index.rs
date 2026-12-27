//! Grid v2 — the lazy `SheetIndex`: a per-sheet index that lets the grid
//! view address any row without materializing the whole sheet.
//!
//! One cheap O(bytes) pre-scan per worksheet replaces every O(sheet) step the
//! materialized (v1) grid path pays:
//!
//!  - **Pre-scan**: a single linear pass over the raw worksheet XML's
//!    `<sheetData>` span recording, per PRESENT row (sparse — a stamped-1M but
//!    nearly-empty sheet indexes a handful of entries): the row number (`@r`,
//!    or the implied previous+1 when absent — §18.3.1.73 r-less .NET streams,
//!    the same rule `SheetModel::from_resolved` applies), the byte offset of
//!    the `<row` start tag into the retained XML, the byte end just past the
//!    row's close (the window-slice seam), the `@ht` height exception, and the
//!    row's populated-column bounds from its cells. It notes the cells
//!    too that can make a row without `@ht` higher ([`Raisers`]).
//!  - **Husk parse**: the `<sheetData>…</sheetData>` content is located
//!    quote-aware (quoted attribute values, comments, CDATA, PIs are all
//!    honored) and spliced OUT; the remaining
//!    "husk" — the original `<worksheet>` start/end tags and every metadata
//!    sibling, with an empty `sheetData` — parses through the EXISTING fork
//!    `parse_worksheet`. This yields cols/§18.3.1.13, sheetFormatPr/§18.3.1.81,
//!    sheetView/§18.3.1.87, mergeCells/§18.3.1.55 and the stamped
//!    dimension/§18.3.1.35 — everything `SheetModel` reads except rows.
//!  - **Closed-form mappings**: [`IndexGeom`] answers extent, row→y,
//!    y→row, col→x and x→col with NO row walk — default-height runs are
//!    arithmetic, rows with a height of their own contribute via the sums of
//!    [`RowHeights`] (O(log #rows with one) per query).
//!
//! Status: LIVE. `grid_extent`, `paint_grid_viewport` and
//! `grid_cell_at` all consume this index via `ensure_geom` (`mod.rs`), with
//! row content materialized per-chunk through `window::ChunkStore` (LRU).
//! The native equivalence tests against the materialized v1
//! `continuous_page` truth are the correctness net: they assert that the
//! index reproduces the eager walk's geometry and row content for the same
//! workbook.
//!
//! FP note (documented design point): `IndexGeom` computes default-height runs
//! by MULTIPLICATION (the closed form), while v1's `paginate` accumulates
//! row-by-row. For heights that are not exactly representable in binary
//! (e.g. `ht="22"` → 88/3 px) the two can differ by ~1 ulp (≈1e-14 relative) —
//! a million times below the geometry hash's 0.01px quantum, and invisible to
//! the equivalence invariant. The index tests assert bit-exactness where the
//! heights are exact (every default-15pt fixture) and a 1e-6px bound otherwise.

use std::ops::Range;
use std::rc::Rc;

use ooxml_sml::ext::{parse_worksheet, ResolvedSheet};

use super::chart_sheet;
use super::heads::Heads;
use super::format::CellFormats;
use super::heights::{given, Raiser, Raisers, RowHeights};
use super::links::CellLinks;
use super::grid::{
    gutters, EMPTY_SHEET_DEFAULT_COLS,
    EMPTY_SHEET_DEFAULT_ROWS,
};
use super::filter::Filters;
use super::merges::{parse_merge_ref, Merges};
use super::notes::Notes;
use super::page_setup::PageSetup;
use super::prints::Prints;
use super::objects::{self, PageObject, SheetObject};
use super::rules::Rules;
use super::spark::Sparks;
use super::runs::RunFamilies;
use super::table::Tables;
use super::text::{self, CellString};
use super::model::{
    cell_column, collect_col_runs, frozen_pane, rows_fit, sheet_defaults, ColRun, ColWidth, ViewFlags, MAX_ADDRESSABLE_ROW,
};

/// One PRESENT `<row>` in the sheetData span (sparse: absent rows have no
/// entry). Byte offsets address the retained worksheet XML.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowEntry {
    /// 1-based row number: `@r`, or implied previous+1 (§18.3.1.73).
    pub(crate) row: u32,
    /// Offset of the `<row` start-tag byte.
    pub(crate) byte_off: u32,
    /// Offset just past the row's closing `>` (self-closing `/>` or `</row>`).
    /// `xml[byte_off..byte_end]` is the complete row element — the window slice.
    pub(crate) byte_end: u32,
    /// Whether `@r` was explicit (the window envelope builder stamps `r` on a
    /// slice's first row when implied numbering would desynchronize).
    pub(crate) explicit_r: bool,
    /// `@ht` in points (§18.3.1.73) — a height exception. `None` → as high as its
    /// text needs ([`super::heights::row_heights`]).
    pub(crate) ht_pt: Option<f64>,
    /// `@hidden` (§18.3.1.73), or the Excel equivalence `ht="0"` +
    /// `customHeight`. A hidden row joins the exception path with height 0.
    pub(crate) hidden: bool,
    /// Min/max 1-based column over the row's cells ([`cell_column`]); 0 = none.
    pub(crate) min_col: u32,
    pub(crate) max_col: u32,
}

/// The per-sheet lazy index: retained XML + sheetData span + sparse row
/// entries + the husk-parsed metadata.
pub(crate) struct SheetIndex {
    pub(crate) name: Rc<str>,
    /// Which of the sheets that the workbook lists it is, from 0. Set by
    /// `index_sheets`, which leaves out those that cannot be read.
    pub(crate) place: usize,
    /// The decompressed worksheet XML, retained (a deliberate memory trade —
    /// strictly smaller than the typed-struct materialization it replaces).
    pub(crate) xml: Vec<u8>,
    /// Byte span of the sheetData CONTENT (between the start tag's `>` and
    /// `</sheetData>`). Empty for `<sheetData/>` or a missing sheetData.
    pub(crate) sheet_data: Range<usize>,
    /// Present rows in document order.
    pub(crate) rows: Vec<RowEntry>,
    /// The cells that can make their rows higher than the default, in the same
    /// order. Few sheets have any.
    pub(super) raisers: Box<[Raiser]>,
    /// What the runs of its inline strings name as their fonts.
    pub(super) run_families: Vec<String>,

    // ── husk-parsed metadata (everything SheetModel reads except rows) ──────
    /// The stamped `<dimension ref>` (§18.3.1.35) — the FILE's claim, kept
    /// distinct from the scanned truth (dimension-distrust).
    pub(crate) stamped_dimension: Option<(u32, u32, u32, u32)>,
    pub(crate) col_runs: Rc<[ColRun]>,
    pub(crate) default_row_height_pt: f64,
    pub(crate) default_col_width: ColWidth,
    pub(crate) view: ViewFlags,
    /// `sheetPr/tabColor` (§18.3.1.93).
    pub(crate) tab_color: Option<Box<ooxml_sml::types::Color>>,
    pub(crate) merges: Rc<Merges>,
    /// Set by [`super::table::read_tables`]: they are in parts of their own.
    pub(crate) tables: Rc<Tables>,
    /// Set by [`super::rules::read_rules`]: they name formats of the workbook.
    pub(crate) rules: Rc<Rules>,
    /// Set by [`super::spark::read_sparks`]: their colours can be those of the workbook.
    pub(crate) sparks: Rc<Sparks>,
    /// Set by [`super::table::read_tables`]: some of them are those of tables.
    pub(crate) filters: Rc<Filters>,
    /// The targets of them set by [`CellLinks::read_targets`]: they are in the sheet's
    /// relationships.
    pub(crate) links: CellLinks,
    /// Set by [`Notes::read`]: they are in parts of their own.
    pub(crate) notes: Rc<Notes>,
    /// What its workbook says of its pages is set by `SmlRenderer::from_xlsx`.
    pub(crate) prints: Rc<Prints>,
    /// The sheet's FROZEN pane (§18.3.1.66; grid view only). `None` for the
    /// overwhelmingly common pane-less sheet AND for `state="split"` — every
    /// pane consumer is gated on this, so pane-less paths are byte-identical.
    pub(crate) pane: Option<super::pane::PaneInfo>,

    // ── scan-derived ranges ──────────────────────────────────────────────────
    /// The bounds of the rows that the file has, with cells or without, and of
    /// their cells; `None` when it has no row. This is what v1's
    /// `model.dimensions` feeds `paginate`, so it is the v1 equivalence range,
    /// but for rows and cells without `@r`, which the fork's `dimensions()` leaves
    /// out: a sheet of such rows alone printed as an empty page. (The stamp is
    /// IGNORED; dimension-distrust supersedes that in v2 via `content_bounds`.)
    pub(crate) used_range_v1: Option<(u32, u32, u32, u32)>,
    /// Scanned content truth: bounds over rows that actually carry cells.
    /// `None` when no cells exist.
    /// The effective v2 extent is `max(stamped, content, kill-the-void)`.
    pub(crate) content_bounds: Option<(u32, u32, u32, u32)>,
    /// The last row and the last column with a cell that shows on paper: one that holds
    /// something, or whose format shows without that ([`Shown`]).
    pub(crate) last_shown: Option<(u32, u32)>,
}

impl SheetIndex {
    /// Build the index from a sheet's raw (decompressed) XML. O(bytes): one
    /// span scan + one row scan + the husk parse (tiny — sheetData is spliced
    /// out).
    ///
    /// `strings` are those of the workbook, or none if the runs of none can raise a row.
    pub(crate) fn build(name: Rc<str>, mut xml: Vec<u8>, formats: &CellFormats, strings: &[CellString]) -> Result<SheetIndex, String> {
        let span = find_sheet_data(&xml);
        let is_chart_sheet = span.is_none() && chart_sheet::is_chart_sheet(&xml);
        if span.is_none() && !is_chart_sheet {
            return Err("neither cells nor a chart".to_string());
        }
        let (content, husk) = match &span {
            Some(sd) if !sd.self_closing => (
                sd.content.clone(),
                // Husk = everything before the content + everything from the
                // end tag on: the ORIGINAL start/end tags survive byte-for-byte
                // (namespace prefixes and attributes preserved).
                [&xml[..sd.content.start], &xml[sd.content.end..]].concat(),
            ),
            // Self-closing or absent sheetData: the XML already IS the husk.
            _ => (0..0, xml.clone()),
        };

        let worksheet = parse_worksheet(&husk).map_err(|e| format!("husk parse failed: {e}"))?;

        let stamped_dimension = worksheet
            .dimension
            .as_deref()
            .and_then(|d| parse_merge_ref(&d.reference))
            .map(|r| (r.min_row, r.min_col, r.max_row, r.max_col));

        // Reuse the model's metadata extractors verbatim over a husk-backed
        // ResolvedSheet (no shared strings needed — the husk has no cells).
        let tab_color = worksheet.sheet_properties.as_ref().and_then(|p| p.tab_color.clone());
        let prints = Rc::new(Prints::of(PageSetup::of(&worksheet, is_chart_sheet), Heads::read(&worksheet, &formats.run_fonts)));
        let rs = ResolvedSheet::new(name.to_string(), worksheet, Vec::new());
        let col_runs = collect_col_runs(&rs);
        let (default_row_height_pt, default_col_width) = sheet_defaults(&rs);
        let view = if is_chart_sheet { ViewFlags::OF_CHART } else { ViewFlags::of(&rs) };
        let merges = Rc::new(Merges::of(&rs));
        let pane = frozen_pane(&rs).filter(|_| !is_chart_sheet);

        let mut raisers = rows_fit(&rs).then(|| Raisers::new(formats, strings, &col_runs, merges.iter().copied().collect()));
        let mut families = RunFamilies::new(&formats.run_fonts);
        let mut shown = Shown::new(formats);
        let rows = scan_rows(&mut xml, content.clone(), &mut raisers, &mut families, &mut shown);
        let last_shown = shown.last;
        let raisers = raisers.map_or(Box::default(), |raisers| raisers.found.into());

        // ── used_range_v1: the fork's dimensions(), of all rows ─────────────
        // DEVIATION (deliberate): rows outside the addressable grid are
        // EXCLUDED from both range folds below. `<row @r>` (§18.3.1.73) is a bare
        // integer — the one worksheet coordinate that never passes through an A1
        // parse — and the fork folds it raw, so `<row r="4000000000">` propagates
        // into `effective_range`/`print_range`/`paginate`, each of
        // which walks `min_row..=max_row` one row at a time. The row is DROPPED,
        // not snapped to the last grid row: snapping would invent a million rows
        // of pagination out of one bogus attribute. Its `RowEntry` is kept so the
        // byte offsets and the implied-row chain stay honest; it simply falls
        // outside every range, so nothing lays it out. See `MAX_ADDRESSABLE_ROW`.
        // The COLUMN axis needs no fold-site check: every column bound here is
        // cell-derived through `parse_a1`, which is already bounded.
        let used_range_v1 = if rows.is_empty() {
            None
        } else {
            let mut min_row = u32::MAX;
            let mut max_row = 0u32;
            let mut min_col = u32::MAX;
            let mut max_col = 0u32;
            for e in &rows {
                if e.row <= MAX_ADDRESSABLE_ROW {
                    min_row = min_row.min(e.row);
                    max_row = max_row.max(e.row);
                }
                if e.max_col > 0 {
                    min_col = min_col.min(e.min_col);
                    max_col = max_col.max(e.max_col);
                }
            }
            // Like the fork, `None` only without a row on the grid; the col
            // bounds pass through unchecked.
            (min_row != u32::MAX).then_some((min_row, min_col, max_row, max_col))
        };

        // ── content bounds: scanned truth over cell-bearing rows ───────────
        let mut cb: Option<(u32, u32, u32, u32)> = None;
        for e in rows.iter().filter(|e| e.max_col > 0 && e.row <= MAX_ADDRESSABLE_ROW) {
            cb = Some(match cb {
                None => (e.row, e.min_col, e.row, e.max_col),
                Some((r0, c0, r1, c1)) => {
                    (r0.min(e.row), c0.min(e.min_col), r1.max(e.row), c1.max(e.max_col))
                }
            });
        }

        Ok(SheetIndex {
            name,
            place: 0,
            xml,
            sheet_data: content,
            rows,
            raisers,
            run_families: families.found,
            stamped_dimension,
            col_runs,
            default_row_height_pt,
            default_col_width,
            view,
            tab_color,
            merges,
            tables: Default::default(),
            rules: Default::default(),
            sparks: Default::default(),
            filters: Default::default(),
            links: Default::default(),
            notes: Default::default(),
            prints,
            pane,
            used_range_v1,
            content_bounds: cb,
            last_shown,
        })
    }

    /// Whether column `col` is HIDDEN (§18.3.1.13 `@hidden` / width-0 +
    /// customWidth).
    pub(crate) fn col_hidden(&self, col: u32) -> bool {
        super::model::col_hidden(&self.col_runs, col)
    }

    /// The pixels column `col` contributes to the rails ([`super::grid::col_px`]).
    pub(crate) fn col_px(&self, col: u32, mdw: f64) -> f64 {
        super::grid::col_px(&self.col_runs, self.default_col_width, col, mdw)
    }

    /// The range of the grid: from A1, as every sheet begins there, however far on
    /// its first cell is, to the last row and column that anything claims
    /// (dimension-distrust): the rows of the file and their cells, or a default
    /// blank grid where it has none, the stamped `<dimension>`
    /// (the scrollbar honors the stamp — extent fidelity, NO trimming), the
    /// scanned content bounds (an understating stamp never cuts content off) and
    /// the merged regions, whose cells past the first need not be written
    /// (§18.3.1.55: a title over empty columns is one cell), and the cells with notes and with
    /// sparklines, which Excel neither writes nor counts in the stamp if they hold nothing.
    /// If NOTHING bounds the columns, the empty-sheet default width applies.
    pub(crate) fn effective_range(&self) -> (u32, u32, u32, u32) {
        let (_, _, mut max_row, mut max_col) =
            self.used_range_v1.unwrap_or((1, 1, EMPTY_SHEET_DEFAULT_ROWS, EMPTY_SHEET_DEFAULT_COLS));
        let claimed = [self.stamped_dimension, self.content_bounds].into_iter().flatten().map(|(_, _, row, col)| (row, col));
        let marked = self.notes.list.iter().map(|note| note.cell);
        for (row, col) in claimed.chain(self.merges.iter().map(|m| (m.max_row, m.max_col))).chain(marked).chain(self.sparks.cells()) {
            (max_row, max_col) = (max_row.max(row), max_col.max(col));
        }
        if max_col == 0 {
            max_col = EMPTY_SHEET_DEFAULT_COLS;
        }
        (1, 1, max_row, max_col)
    }

    /// The heights that the file gives its rows, in points.
    pub(super) fn given_heights(&self) -> impl Iterator<Item = (u32, f64)> + '_ {
        self.rows.iter().filter_map(|row| Some((row.row, given(row.hidden, row.ht_pt)?)))
    }

    /// Build the closed-form geometry over the [`Self::effective_range`].
    /// `mdw` is the measured Maximum Digit Width (§18.3.1.13);
    /// `objects` are what is drawn on the sheet — the range extends
    /// under it exactly as `plan_pages` extends it. A chart sheet has no rows and no columns,
    /// and what the margins leave of its page is all that shows.
    pub(crate) fn geom(&self, heights: Rc<RowHeights>, mdw: f64, objects: &[SheetObject]) -> IndexGeom {
        if self.view.is_chart {
            let (_, _, content_w, content_h) = self.prints.setup.room;
            let objects = objects::place_on_page(objects, (content_w, content_h)).into();
            return IndexGeom { min_row: 1, max_row: 0, min_col: 1, max_col: 0, heights, col_x: vec![0.0], content_w, content_h, objects, headings: false };
        }
        let (min_row, min_col, mut max_row, mut max_col) = self.effective_range();

        let mut geom = IndexGeom {
            min_row,
            max_row,
            min_col,
            max_col,
            heights,
            col_x: vec![0.0],
            content_w: 0.0,
            content_h: 0.0,
            objects: Rc::default(),
            headings: self.view.headings,
        };

        // Column rails: flat prefix over the (≤16,384-wide) range — a flat
        // rails vec is cheap at this width. Sequential accumulation
        // in the same order as `split_col_bands`, so the sums are FP-identical.
        let mut x = 0.0;
        for c in min_col..=max_col {
            x += self.col_px(c, mdw);
            geom.col_x.push(x);
        }

        // ── What is drawn on the sheet, and the range under it — mirrors
        // paginate's loop exactly ────
        if !objects.is_empty() {
            let col_px = |col| self.col_px(col, mdw);
            geom.objects = objects::place(objects, &col_px, &|row| geom.row_top(row)).into();
            let (far_x, far_y) = objects::far_corner(&*geom.objects);
            while *geom.col_x.last().unwrap() < far_x - 0.01 && max_col < 16_384 {
                max_col += 1;
                geom.col_x.push(*geom.col_x.last().unwrap() + col_px(max_col));
            }
            let mut bottom = geom.row_top(max_row + 1);
            while bottom < far_y - 0.01 && max_row < 1_048_576 {
                max_row += 1;
                bottom += geom.heights.of(max_row);
            }
            geom.max_col = max_col;
            geom.max_row = max_row;
        }

        geom.content_w = *geom.col_x.last().unwrap();
        geom.content_h = geom.row_top(geom.max_row + 1);
        geom
    }

    // ── Grid v2: the synthetic-envelope window slice ─────────────────────────

    /// Index range `[lo, hi)` of the present-row entries whose row numbers fall
    /// in `[r0, r1]` (entries are in document order; well-formed sheets are
    /// row-ascending, so `partition_point` is exact — a malformed out-of-order
    /// stream degrades to a slightly-wider window, never a wrong parse).
    pub(crate) fn entry_range(&self, r0: u32, r1: u32) -> (usize, usize) {
        let lo = self.rows.partition_point(|e| e.row < r0);
        let hi = self.rows.partition_point(|e| e.row <= r1);
        (lo, hi)
    }

    /// What the file has for a row, nothing if it does not write it.
    pub(super) fn row_xml(&self, row: u32) -> &[u8] {
        let (first, end) = self.entry_range(row, row);
        self.rows[first..end].first().map_or(&[], |row| &self.xml[row.byte_off as usize..row.byte_end as usize])
    }

    /// Build the synthetic envelope for the entries `[lo, hi)`, which are not
    /// none: the retained XML's own pre-sheetData bytes (the ORIGINAL
    /// `<worksheet>` start tag, namespace/prefix declarations, metadata siblings
    /// and the original `<sheetData>` start tag — so prefixed `<x:row>` streams
    /// parse with their declarations intact) + the exact row-element byte slice +
    /// the end tags of the two elements around it. What the file has after its rows
    /// is no part of a row, and a sheet can have 100,000 merged regions there, to be
    /// read anew for each block of rows that scrolls by. When the slice's FIRST row
    /// is r-less, its true row number (which the index knows) is stamped as an
    /// explicit `r` attribute so implied previous+1 numbering (§18.3.1.73)
    /// re-synchronizes; subsequent r-less rows then imply correctly from it.
    ///
    /// The result parses through the EXISTING fork `parse_worksheet` — the same
    /// entry point the full sheet uses. NO fork changes.
    pub(crate) fn envelope(&self, lo: usize, hi: usize) -> Vec<u8> {
        let pre = &self.xml[..self.sheet_data.start];
        let first = &self.rows[lo];
        let rows = &self.xml[first.byte_off as usize..self.rows[hi - 1].byte_end as usize];
        let mut out = Vec::with_capacity(pre.len() + rows.len() + 64);
        out.extend_from_slice(pre);
        if first.explicit_r {
            out.extend_from_slice(rows);
        } else {
            // Stamp `r` right after the tag name: `<row` / `<x:row` → `… r="N"`.
            let nl = 1 + name_len(&rows[1..]); // length of "<name"
            out.extend_from_slice(&rows[..nl]);
            out.extend_from_slice(format!(" r=\"{}\"", first.row).as_bytes());
            out.extend_from_slice(&rows[nl..]);
        }
        for start_tag in [pre.iter().rposition(|&b| b == b'<'), next_tag(pre, 0).map(|tag| tag.0)].into_iter().flatten() {
            let name = &pre[start_tag + 1..];
            out.extend_from_slice(b"</");
            out.extend_from_slice(&name[..name_len(name)]);
            out.push(b'>');
        }
        out
    }
}

/// Closed-form grid geometry derived from a [`SheetIndex`] + the measured
/// MDW: extent, row↔y through [`RowHeights`], col↔x via the flat rails.
pub(crate) struct IndexGeom {
    pub(crate) min_row: u32,
    pub(crate) max_row: u32,
    pub(crate) min_col: u32,
    pub(crate) max_col: u32,
    pub(crate) heights: Rc<RowHeights>,
    /// Flat column rails relative to `min_col`'s left edge:
    /// `col_x[k]` = left of column `min_col + k`; last entry = right edge.
    col_x: Vec<f64>,
    pub(crate) content_w: f64,
    pub(crate) content_h: f64,
    /// What is drawn on the sheet, in content space: every window shares it.
    pub(crate) objects: Rc<[PageObject]>,
    /// [`ViewFlags::headings`].
    headings: bool,
}

impl IndexGeom {
    /// How wide the row numbers beside the grid are and how high the column
    /// letters above it: nothing for a sheet that hides them.
    pub(crate) fn gutters(&self) -> (f64, f64) {
        gutters(self.headings, self.max_row)
    }

    /// y of row `r`'s TOP edge relative to `min_row`'s top (the rails origin).
    /// Defined for any row (a row below `min_row` maps negative — the same
    /// contract as paginate's `row_top` closure, used by drawing anchors).
    pub(crate) fn row_top(&self, r: u32) -> f64 {
        if r >= self.min_row {
            self.heights.between(self.min_row, r)
        } else {
            -self.heights.between(r, self.min_row)
        }
    }

    /// The row whose band contains content-y `y` (bands are `[top, top+h)`),
    /// clamped to `[min_row, max_row]`.
    pub(crate) fn row_at_y(&self, y: f64) -> u32 {
        self.heights.row_at(y, self.min_row, self.max_row)
    }

    /// x of column `c`'s LEFT edge relative to `min_col`'s left
    /// (`min_col ≤ c ≤ max_col + 1`; `max_col + 1` = the right edge).
    pub(crate) fn col_left(&self, c: u32) -> f64 {
        self.col_x[(c - self.min_col) as usize]
    }

    /// The flat column rails (`col_x[k]` = left of `min_col + k`; last entry =
    /// the right edge) — the windowed page builder's column geometry.
    pub(crate) fn col_rails(&self) -> &[f64] {
        &self.col_x
    }

    /// The column whose band contains content-x `x`, clamped to
    /// `[min_col, max_col]`. O(log #cols) over the flat rails.
    pub(crate) fn col_at_x(&self, x: f64) -> u32 {
        if x <= 0.0 || self.col_x.len() < 2 {
            return self.min_col;
        }
        let k = self.col_x.partition_point(|&r| r <= x);
        self.min_col + (k.saturating_sub(1) as u32).min(self.max_col - self.min_col)
    }

    /// Full grid extent INCLUDING the sticky [`Self::gutters`], closed-form.
    pub(crate) fn extent_px(&self) -> (f64, f64) {
        let (gut_w, gut_h) = self.gutters();
        (self.content_w + gut_w, self.content_h + gut_h)
    }
}

// ─── raw-XML scanning ────────────────────────────────────────────────────────

/// Where the `>` is that closes the start tag which `b` begins with, honoring
/// single/double-quoted attribute values so a `>` inside a quoted value is not
/// mistaken for the tag end. `None` if unterminated.
///
/// **`None` is final for the caller's scan.** It means this call read to the end
/// of the input, so a loop that steps one character and tries the next `<`
/// re-reads the whole tail each time: quadratic on a part with many unterminated
/// tags (400,000 of them took minutes).
pub(super) fn find_tag_end(b: &[u8]) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &c) in b.iter().enumerate().skip(1) {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                b'"' | b'\'' => quote = Some(c),
                b'>' => return Some(i),
                _ => {}
            },
        }
    }
    None
}

/// The located sheetData element: content span + whether it was self-closing.
struct SheetDataSpan {
    /// CONTENT byte range (between the start tag's `>` and `</sheetData>`).
    content: Range<usize>,
    self_closing: bool,
}

/// The local part of an XML name (after the `prefix:`, if any) — .NET
/// exporters write `<x:row>`/`<x:sheetData>` streams.
fn local_name(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&b| b == b':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// Byte length of the element name starting at `b[0]` (after `<` / `</`).
fn name_len(b: &[u8]) -> usize {
    b.iter()
        .position(|&c| matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>'))
        .unwrap_or(b.len())
}

/// Skip a non-element markup construct starting at `b[i] == b'<'`:
/// comment, CDATA section, DOCTYPE, or processing instruction. Returns the
/// offset just past it, or `None` if `b[i..]` is not such a construct.
fn skip_special(b: &[u8], i: usize) -> Option<usize> {
    let rest = &b[i..];
    if rest.starts_with(b"<!--") {
        return Some(find_sub(b, i + 4, b"-->").map_or(b.len(), |p| p + 3));
    }
    if rest.starts_with(b"<![CDATA[") {
        return Some(find_sub(b, i + 9, b"]]>").map_or(b.len(), |p| p + 3));
    }
    if rest.starts_with(b"<!") {
        return Some(find_tag_end(rest).map_or(b.len(), |e| i + e + 1));
    }
    if rest.starts_with(b"<?") {
        return Some(find_sub(b, i + 2, b"?>").map_or(b.len(), |p| p + 2));
    }
    None
}

/// The next tag of `b` from `i` on, a start tag or an end tag: where its `<` and its
/// `>` are.
pub(super) fn next_tag(b: &[u8], mut i: usize) -> Option<(usize, usize)> {
    loop {
        i += b[i..].iter().position(|&c| c == b'<')?;
        match skip_special(b, i) {
            Some(next) => i = next,
            None => return Some((i, i + find_tag_end(&b[i..])?)),
        }
    }
}

/// The text in `xml` from `at` to the next tag, with its references read and with what stands
/// in CDATA (XML 1.0 §2.4, §2.7). None of it if it is not UTF-8.
pub(super) fn text_at(xml: &[u8], mut at: usize) -> String {
    let as_text = |bytes| std::str::from_utf8(bytes).unwrap_or_default();
    let mut text = String::new();
    loop {
        let end = xml[at..].iter().position(|&c| c == b'<').map_or(xml.len(), |len| at + len);
        text += &ooxml_xml::unescape(as_text(&xml[at..end]));
        let Some(next) = skip_special(xml, end) else { return text };
        if let Some(raw) = xml[end..next].strip_prefix(b"<![CDATA[") {
            text += as_text(raw.strip_suffix(b"]]>").unwrap_or(raw));
        }
        at = next;
    }
}

/// The local name in the tag that `b` begins with, and whether it is an end tag.
pub(super) fn tag_name(b: &[u8]) -> (&[u8], bool) {
    let ends = b.starts_with(b"</");
    let name = &b[1 + usize::from(ends)..];
    (local_name(&name[..name_len(name)]), ends)
}

/// Whether a tag is the start of an element called `t`.
pub(super) fn starts_text(tag: &[u8]) -> bool {
    tag_name(tag) == (b"t", false)
}

/// First occurrence of `needle` at/after `from`.
fn find_sub(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from >= b.len() {
        return None;
    }
    b[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| from + p)
}

/// Locate the `<sheetData>` element's content span (quote-/comment-/CDATA-
/// aware). Returns `None` when the document has no sheetData element.
fn find_sheet_data(b: &[u8]) -> Option<SheetDataSpan> {
    let mut i = 0usize;
    let mut inside: Option<usize> = None; // content start once inside sheetData
    while let Some((tag, end)) = next_tag(b, i) {
        i = end + 1;
        let (name, ends) = tag_name(&b[tag..]);
        if name != b"sheetData" {
            continue;
        }
        match inside {
            Some(start) if ends => return Some(SheetDataSpan { content: start..tag, self_closing: false }),
            None if !ends && b[end - 1] == b'/' => return Some(SheetDataSpan { content: i..i, self_closing: true }),
            None if !ends => inside = Some(i),
            _ => {}
        }
    }
    // Unterminated sheetData (malformed): treat the rest as content.
    inside.map(|start| SheetDataSpan { content: start..b.len(), self_closing: false })
}

/// Finds the last row and the last column that have something to show on paper. A cell that the
/// file writes for its font or its number format alone shows nothing while it is empty.
/// Declared: that Excel leaves those out is not measured, but the scales that it saved in the
/// files of sheets that are made to fit say so.
struct Shown<'a> {
    formats: &'a CellFormats,
    last: Option<(u32, u32)>,
    /// The cell that is empty as far as it is read.
    empty: Option<(u32, u32)>,
}

impl<'a> Shown<'a> {
    fn new(formats: &'a CellFormats) -> Self {
        Shown { formats, last: None, empty: None }
    }

    /// A cell begins, with this start tag.
    fn cell(&mut self, (row, col): (u32, u32), tag: &str) {
        self.empty = None;
        // Most cells lie before one that shows.
        if row > MAX_ADDRESSABLE_ROW || self.last.is_some_and(|last| row <= last.0 && col <= last.1) {
            return;
        }
        let format = self.formats.place(attr_val(tag, "s").and_then(|s| s.parse().ok()));
        self.empty = Some((row, col));
        if self.formats.get(format).prints_empty() {
            self.holds();
        }
    }

    /// What was read last is not empty.
    fn holds(&mut self) {
        if let Some((row, col)) = self.empty.take() {
            let (last_row, last_col) = self.last.unwrap_or_default();
            self.last = Some((last_row.max(row), last_col.max(col)));
        }
    }
}

/// The pre-scan row pass: walk the sheetData content span and
/// record one [`RowEntry`] per `<row>` start tag — `@r` or implied numbering,
/// byte offsets, `@ht`, and the populated-column bounds from its cells. The
/// cells of rows without a height go to `raisers` too, if there are any to find, and the
/// tags in inline strings to `families`. `shown` sees all cells.
/// White space that is no part of a text goes on the way ([`text::trim`]).
fn scan_rows(b: &mut [u8], span: Range<usize>, raisers: &mut Option<Raisers>, families: &mut RunFamilies, shown: &mut Shown) -> Vec<RowEntry> {
    let mut out: Vec<RowEntry> = Vec::new();
    let mut next_row: u32 = 1;
    let mut last_col = 0;
    let mut i = span.start;
    let end = span.end;
    while let Some((at, tag_gt)) = next_tag(&b[..end], i) {
        i = tag_gt + 1;
        let (local, ends) = tag_name(&b[at..]);
        // The row that is not closed yet.
        let open = out.last_mut().filter(|e| e.byte_end == 0);
        if ends {
            if let Some(e) = open.filter(|_| local == b"row") {
                e.byte_end = i as u32;
            }
        } else if local == b"row" {
            // A previous row never closed (malformed) ends where this one starts.
            if let Some(e) = open {
                e.byte_end = at as u32;
            }
            let tag = std::str::from_utf8(&b[at..=tag_gt]).unwrap_or("");
            let r_attr = attr_val(tag, "r").and_then(|v| v.parse::<u32>().ok());
            let ht_pt = attr_val(tag, "ht").and_then(|v| v.parse::<f64>().ok());
            // Hidden (§18.3.1.73): @hidden, or the Excel equivalence ht="0" +
            // customHeight (float-dust guarded) — mirrors model::row_hidden.
            let hidden = attr_bool_on(tag, "hidden")
                || (attr_bool_on(tag, "customHeight")
                    && ht_pt.is_some_and(|h| h.abs() < super::model::HIDDEN_ZERO_EPS));
            let row = r_attr.unwrap_or(next_row);
            // `saturating_add` mirrors `build_rows`: `<row r="4294967295">` would
            // otherwise overflow the implied-row counter (debug panic / release
            // wrap). Out-of-grid rows are dropped from the RANGES, not from the
            // scan, so the entry itself is still pushed (byte offsets stay honest
            // and following cells attach to the right row).
            next_row = row.saturating_add(1);
            last_col = 0;
            if let Some(raisers) = raisers {
                raisers.row(row, given(hidden, ht_pt).is_none(), tag);
            }
            out.push(RowEntry {
                row,
                byte_off: at as u32,
                byte_end: if b[tag_gt - 1] == b'/' { i as u32 } else { 0 },
                explicit_r: r_attr.is_some(),
                ht_pt,
                hidden,
                min_col: 0,
                max_col: 0,
            });
        } else if local == b"c" {
            // Only cells INSIDE the open row count toward its bounds.
            let Some(e) = open else { continue };
            let tag = std::str::from_utf8(&b[at..=tag_gt]).unwrap_or("");
            let Some(col) = cell_column(attr_val(tag, "r"), &mut last_col) else { continue };
            e.min_col = if e.max_col == 0 { col } else { e.min_col.min(col) };
            e.max_col = e.max_col.max(col);
            shown.cell((e.row, col), tag);
            if let Some(raisers) = raisers {
                raisers.cell(col, tag, at);
            }
        } else if local == b"t" {
            shown.holds();
            text::trim(&mut b[..end], at, tag_gt);
        } else {
            if matches!(local, b"v" | b"f" | b"is") {
                shown.holds();
            }
            families.tag(local, &b[at..=tag_gt]);
            if let Some(raisers) = raisers {
                raisers.inside(local, b, at..tag_gt + 1);
            }
        }
    }
    if let Some(e) = out.last_mut().filter(|e| e.byte_end == 0) {
        e.byte_end = end as u32;
    }
    out
}

/// Whether boolean attribute `name` is ON in a start tag (`ST_Xstring bool`:
/// `"1"`/`"true"`; absent or `"0"`/`"false"` → off, mirroring
/// `ooxml_xml::ooxml_bool`).
pub(super) fn attr_bool_on(tag: &str, name: &str) -> bool {
    attr_bool(tag, name, false)
}

/// The same for one that has the value `unless` where the tag does not name it.
pub(super) fn attr_bool(tag: &str, name: &str, unless: bool) -> bool {
    attr_val(tag, name).map_or(unless, |value| matches!(value, "1" | "true"))
}

/// The value of attribute `name` in a start tag, walking attributes properly
/// (whole-name match, prefix-tolerant, single- or double-quoted values).
/// Returns the value as it is written. Whoever takes a name or a text from it reads the
/// references in it (`decode_char_refs`). Declared: a number, an address or one of the
/// standard's own words is known only without any.
pub(super) fn attr_val<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    let b = tag.as_bytes();
    // Skip "<name" (or "</name").
    let mut i = 1 + name_len(&b[1..]);
    while i < b.len() {
        // Skip whitespace.
        while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        if i >= b.len() || matches!(b[i], b'>' | b'/') {
            return None;
        }
        // Attribute name.
        let ns = i;
        while i < b.len() && !matches!(b[i], b'=' | b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') {
            i += 1;
        }
        let aname = &tag[ns..i];
        // Skip whitespace, expect '='.
        while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            // Valueless (malformed) attribute — keep walking.
            continue;
        }
        i += 1;
        while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        if i >= b.len() || !matches!(b[i], b'"' | b'\'') {
            return None;
        }
        let quote = b[i];
        i += 1;
        let vs = i;
        while i < b.len() && b[i] != quote {
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        let val = &tag[vs..i];
        i += 1;
        if local_name(aname.as_bytes()) == name.as_bytes() {
            return Some(val);
        }
    }
    None
}

// ─── scanner paranoia tests (the quote-aware discipline) ─────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

    fn ws(body: &str) -> Vec<u8> {
        format!("<worksheet xmlns=\"{NS}\"><sheetData>{body}</sheetData></worksheet>").into_bytes()
    }

    fn build(body: &str) -> SheetIndex {
        SheetIndex::build("T".into(), ws(body), &Default::default(), &[]).expect("index build")
    }

    #[test]
    fn a_text_ends_with_the_next_tag() {
        for (xml, text) in [
            ("a &#65;&lt;</f>b", "a A<"),
            ("a<![CDATA[<&#65;>]]>b<!-- c -->d<?e f?>&amp;<g/>h", "a<&#65;>bd&"),
            ("<f/>a", ""),
            ("a", "a"),
            ("a<![CDATA[b", "ab"),
            ("a<!-- b", "a"),
            ("", ""),
        ] {
            assert_eq!(text_at(xml.as_bytes(), 0), text, "{xml}");
        }
        assert_eq!(text_at(b"\xff<f/>", 0), "");
    }

    #[test]
    fn self_closing_rows_and_the_last_row_before_sheetdata_end() {
        let idx = build(r#"<row r="1"/><row r="2"><c r="B2" t="n"><v>5</v></c></row>"#);
        assert_eq!(idx.rows.len(), 2);
        let s0 = &idx.xml[idx.rows[0].byte_off as usize..idx.rows[0].byte_end as usize];
        assert_eq!(s0, br#"<row r="1"/>"#, "self-closing slice is the exact element");
        let s1 = &idx.xml[idx.rows[1].byte_off as usize..idx.rows[1].byte_end as usize];
        assert!(s1.starts_with(b"<row r=\"2\"") && s1.ends_with(b"</row>"));
        // The last row's end abuts </sheetData> exactly.
        assert_eq!(idx.rows[1].byte_end as usize, idx.sheet_data.end);
        assert_eq!((idx.rows[1].min_col, idx.rows[1].max_col), (2, 2));
    }

    #[test]
    fn r_less_rows_imply_previous_plus_one_from_the_start() {
        // First row r-less → implied 1 (§18.3.1.73); the run continues; an
        // explicit r resyncs; a trailing bare <row/> follows it.
        let idx = build(r#"<row><c r="A1"/></row><row><c r="A2"/></row><row r="7"/><row/>"#);
        let nums: Vec<(u32, bool)> = idx.rows.iter().map(|e| (e.row, e.explicit_r)).collect();
        assert_eq!(nums, vec![(1, false), (2, false), (7, true), (8, false)]);
    }

    #[test]
    fn cdata_comments_and_quotes_do_not_fool_the_scanner() {
        // CDATA containing a fake </sheetData> AND a fake <row>; a comment
        // containing a fake row; single-quoted attributes; an attribute value
        // containing '>'.
        let body = concat!(
            r#"<row r="1"><c r="A1" t="inlineStr"><is><t><![CDATA[</sheetData> <row r="999"><c r="Z999"/>]]></t></is></c></row>"#,
            r#"<!-- <row r="777"><c r="Y777"/> --> "#,
            r#"<row r='2' ht='30.75' x="a>b"><c r='C2'/></row>"#
        );
        let idx = build(body);
        assert_eq!(idx.rows.len(), 2, "fake rows in CDATA/comments not indexed");
        assert_eq!(idx.rows[0].row, 1);
        assert_eq!((idx.rows[1].row, idx.rows[1].ht_pt), (2, Some(30.75)));
        assert_eq!((idx.rows[1].min_col, idx.rows[1].max_col), (3, 3), "single-quoted @r");
        assert_eq!(idx.content_bounds, Some((1, 1, 2, 3)));
        assert_eq!(idx.stamped_dimension, None, "no <dimension> in this husk");
    }

    #[test]
    fn prefixed_dotnet_stream_scans_by_local_name() {
        // .NET exporters write <x:worksheet>/<x:sheetData>/<x:row> streams;
        // the scanner matches LOCAL names (the husk keeps the original tags).
        let xml = format!(
            r#"<x:worksheet xmlns:x="{NS}"><x:sheetData><x:row><x:c r="A1"/></x:row><x:row r="5" ht="24"/></x:sheetData></x:worksheet>"#
        );
        let sd = find_sheet_data(xml.as_bytes()).expect("sheetData located");
        assert!(!sd.self_closing);
        let rows = scan_rows(&mut xml.clone().into_bytes(), sd.content.clone(), &mut None, &mut RunFamilies::new(&CellFormats::default().run_fonts), &mut Shown::new(&CellFormats::default()));
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].row, rows[0].explicit_r, rows[0].max_col), (1, false, 1));
        assert_eq!((rows[1].row, rows[1].ht_pt), (5, Some(24.0)));
        assert!(xml.as_bytes()[rows[0].byte_off as usize..].starts_with(b"<x:row"));
    }

    #[test]
    fn self_closing_sheetdata_yields_no_rows_and_no_range() {
        let xml = format!(
            r#"<worksheet xmlns="{NS}"><dimension ref="A1"/><sheetData/></worksheet>"#
        );
        let idx = SheetIndex::build("T".into(), xml.into_bytes(), &Default::default(), &[]).expect("build");
        assert!(idx.rows.is_empty());
        assert!(idx.sheet_data.is_empty());
        assert_eq!(idx.used_range_v1, None, "the fork-mirror range of an empty sheet");
        assert_eq!(idx.content_bounds, None);
        assert_eq!(idx.stamped_dimension, Some((1, 1, 1, 1)), "single-cell dimension ref");
    }

    #[test]
    fn attr_extraction_is_whole_name_and_order_independent() {
        // `r` must not match inside `spans`/`customFormat`/`thickBot`, and
        // attribute order must not matter.
        let tag = r#"<row spans="1:10" customFormat="1" thickBot="1" ht="12.75" r="42">"#;
        assert_eq!(attr_val(tag, "r"), Some("42"));
        assert_eq!(attr_val(tag, "ht"), Some("12.75"));
        assert_eq!(attr_val(tag, "missing"), None);
        assert_eq!(attr_val(r#"<c thick="1" r="B7">"#, "r"), Some("B7"));
        // No attributes at all.
        assert_eq!(attr_val("<row>", "r"), None);
        assert_eq!(attr_val("<row/>", "r"), None);
    }

    #[test]
    fn husk_carries_metadata_while_rows_stay_out_of_it() {
        // cols / sheetFormatPr / mergeCells / sheetView survive the husk parse;
        // the (spliced-out) rows arrive ONLY via the scan.
        let xml = format!(
            r#"<worksheet xmlns="{NS}"><dimension ref="B2:D9"/><sheetViews><sheetView workbookViewId="0" showGridLines="0"/></sheetViews><sheetFormatPr defaultRowHeight="12" defaultColWidth="11"/><cols><col min="2" max="3" width="14" customWidth="1"/></cols><sheetData><row r="2" ht="20"><c r="B2" t="n"><v>1</v></c></row></sheetData><mergeCells count="1"><mergeCell ref="B2:C3"/></mergeCells></worksheet>"#
        );
        let idx = SheetIndex::build("T".into(), xml.into_bytes(), &Default::default(), &[]).expect("build");
        assert_eq!(idx.default_row_height_pt, 12.0);
        assert_eq!(idx.default_col_width, ColWidth::Stored(11.0));
        assert!(!idx.view.grid_lines);
        assert_eq!(idx.col_runs.len(), 1);
        assert_eq!((idx.col_runs[0].min, idx.col_runs[0].max), (2, 3));
        assert_eq!(idx.merges.iter().count(), 1);
        assert_eq!(idx.stamped_dimension, Some((2, 2, 9, 4)));
        assert_eq!(idx.rows.len(), 1);
        assert_eq!(idx.rows[0].ht_pt, Some(20.0));
    }
}
