//! Excel (SpreadsheetML) renderer.
//!
//! The web-sys-free foundation: an owned [`model::SheetModel`] from
//! `ooxml_sml`'s parsed `Worksheet` / `ResolvedSheet`, a [`grid`] geometry layer
//! that turns the used range into print-page [`grid::SheetPage`] structs with
//! deterministic geometry hashes, and a [`shim`] that contains the strict
//! `<col>` `@min`/`@max` parse failure re-armed by `sml-styling`.
//!
//! It is wired into the `Viewer` facade: [`SmlRenderer`] owns the workbook +
//! the tolerant-loaded sheets, builds [`model::SheetModel`]s (measuring MDW from
//! the loaded normal font), paginates them, and streams the pages into the
//! Viewer's SHARED `sml_pages` / `layout_gen` / page-ready callback (option-A
//! borrowed shared state — the renderer holds NO back-reference to `Viewer`,
//! avoiding the doc-switch RefCell aliasing failure mode). [`render`] paints a
//! page through the shared `engine::paint` / `engine::fonts` seam.
//!
//! Spec grounding (ECMA-376 Part 1, §18 SpreadsheetML):
//!  - §18.3.1.13  `col@width` — character units of the normal font's Maximum
//!    Digit Width; the width↔pixel formulas live in [`grid`].
//!  - §18.3.1.35  `dimension` — the used range; sparse iteration over it.
//!  - §18.3.1.73  `row@ht` — points.
//!  - §18.3.1.81  `sheetFormatPr` — defaultRowHeight / defaultColWidth.
//!  - §18.3.1.87  `sheetView`: gridlines, zeros and headings are shown by default.

#![cfg_attr(not(test), allow(dead_code))]

mod attached;
mod bar;
pub(crate) mod blank;
mod chart_sheet;
mod controls;
pub(crate) mod drawings;
mod edges;
mod fill;
mod filter;
mod fit;
pub(crate) mod format;
mod formula;
pub(crate) mod grid;
pub(crate) mod heights;
mod icons;
pub(crate) mod index;
mod limit;
pub(crate) mod links;
mod look;
pub(crate) mod merges;
pub(crate) mod model;
pub(crate) mod notes;
pub(crate) mod objects;
pub(crate) mod pane;
mod pivot;
mod points;
mod reads;
pub(crate) mod render;
mod rules;
mod runs;
mod scale;
pub(crate) mod select;
pub(crate) mod shim;
mod shape_text;
mod sign;
mod slant;
mod spread;
mod table;
mod table_styles;
mod text;
mod turn;
mod twice;
pub(crate) mod window;
mod wrap;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::BuildHasher;
use std::rc::Rc;

use ooxml_sml::types::SheetState;
use wasm_bindgen::JsValue;

use crate::engine::fonts::FontCache;
use crate::engine::images::{ImageBytes, PartBytes};
use crate::engine::opc;
use crate::repair::strict::downgrade_strict_package;

use chart_sheet::ChartPage;
use format::CellFormats;
use grid::{paginate, PageBox, SheetPage};
use index::{IndexGeom, SheetIndex};
use links::{CellLinks, Goal};
use look::Looks;
use model::{SheetFont, SheetModel};
use objects::{FoundShape, PageObject, Shape, SheetObject};
use runs::RunFonts;
use shim::SheetWarning;
use text::CellString;

/// The Excel renderer's document-specific state — Grid v2 (the lazy-index
/// model).
///
/// Load builds one cheap O(bytes) [`SheetIndex`] per sheet (pre-scan + husk
/// parse through the EXISTING fork seams) — the eager full materialization
/// (`load_sheets_tolerant` → `resolved_sheet` → `from_resolved` over all
/// cells) is GONE from the load path. Everything
/// geometric (extent, scroll mapping, rails) answers closed-form off the
/// index; cell CONTENT materializes per scroll window via synthetic-envelope
/// slice parses cached in a chunk LRU (`window.rs`).
pub(crate) struct SmlRenderer {
    /// Per-sheet lazy indexes in workbook order (failed-and-unrecoverable
    /// sheets dropped — the shim's Layer-1 containment, now per index build).
    pub(crate) indexes: Vec<SheetIndex>,
    book: WorkbookPart,
    /// Workbook shared strings (§18.4), self-parsed at load via the fork's
    /// generated `SharedStrings` parser (workbook-global, eager by design:
    /// every window needs it). The cells share them.
    shared_strings: Vec<CellString>,
    /// The Normal style's font, which column widths count digits of and the
    /// headings of the grid are written in.
    normal_font: SheetFont,
    /// What each cell format gives a cell.
    formats: Rc<CellFormats>,
    /// See [`Self::font_families`].
    font_families: Vec<String>,
    /// Workbook-level colour resolution context: theme palette (self-parsed
    /// from `xl/theme/theme1.xml`) + effective indexed palette (§18.8.27).
    color_ctx: model::ColorCtx,
    /// What is drawn on each sheet, per SHEET NAME (§18.3.1.36 + §20.5), OPC-parsed
    /// at load through the shared package handle (no bytes are retained
    /// afterwards). Keyed by name (not index) because a
    /// dropped sheet shifts `indexes` off workbook order.
    pub(crate) drawings: HashMap<String, Rc<[SheetObject]>>,
    /// Picture media bytes collected from the drawing rels at load, keyed by
    /// the sheet-namespaced image key (`sml::{sheetIdx}::{relId}`). The Viewer
    /// drains these into its shared `images` map so the JS decode pipeline
    /// (imageRefs → createImageBitmap → setImageBitmap) turns them into
    /// `ImageBitmap`s — the exact PML extract-at-load contract.
    images: Vec<(String, ImageBytes)>,
    /// Raw chart-part XML collected at load, keyed by the chart key. The
    /// Viewer drains these into its shared `chart_xml` map (the exact
    /// `PmlRenderer::take_charts` contract) — the paint path reads them back
    /// via the borrowed map, so charts survive the drain.
    chart_parts: Vec<(String, PartBytes)>,
    /// Per-sheet load warnings (e.g. `<col>` widths repaired / sheet dropped),
    /// for later surfacing via documentInfo.
    warnings: Vec<SheetWarning>,
    /// The print-page box every sheet paginates into (one shared print page;
    /// per-sheet page sizing is not implemented).
    page_box: PageBox,
    /// Per-sheet closed-form geometry, measured in the fonts of the last layout.
    geoms: RefCell<HashMap<usize, Rc<GeomState>>>,
    /// The chunk LRU: materialized row slices keyed (sheet, chunk).
    /// SHARED between the grid view's windows and the lazy paged fills.
    chunks: RefCell<window::ChunkStore>,
    /// The rows that rules have read besides those of the pages.
    pub(crate) ruled: RefCell<reads::Kept>,
    /// What the rules go by of the cells in their areas, by the sheet, once one has been
    /// asked for it. It stays when blocks of rows are let go, as it takes a look at all rows.
    found: RefCell<HashMap<usize, reads::AllFound>>,
    /// The serial number of the time now, once the host has said what it is.
    now: Cell<Option<f64>>,
    /// Per-sheet lazy print plans (metadata-only page math), built as
    /// `run_layout` streams. Indexed by plan order (skipped sheets absent).
    plans: RefCell<Vec<PlanEntry>>,
    /// Flat streamed-page index → its plan page + materialized flag, parallel
    /// to the Viewer's shared `sml_pages`. A page starts as a skeleton and is
    /// filled (cells via the chunk LRU) on first paint — the filled `SheetPage`
    /// in `sml_pages` IS the per-page geometry cache (repaints are free).
    page_map: RefCell<Vec<PageSlot>>,
    /// The shapes that the last search found, and which of them it is at.
    found_shapes: RefCell<FoundShapes>,
    active_shape: RefCell<Option<Rc<Shape>>>,
    /// The last place that was asked for, by the sheet and what names it there: a pointer
    /// stays over a link for a while, and a workbook can define a million names.
    last_place: RefCell<Option<(usize, String, Option<Goal>)>>,
}

/// The shapes with what was looked for last, by the sheet. A search goes over a sheet in
/// pieces and comes back to it, and the texts of its shapes are looked through once.
#[derive(Default)]
struct FoundShapes {
    needle: String,
    opts: crate::SearchOpts,
    sheets: HashMap<usize, LookedThrough>,
}

/// The shapes of a sheet as they lay when they were looked through, and what was found.
type LookedThrough = (Rc<[PageObject]>, Rc<[ShapeHit]>);

/// A shape with what is looked for, and the cell (row, column) that it is found in.
pub(crate) struct ShapeHit {
    cell: (u32, u32),
    found: FoundShape,
}

/// One sheet's lazy pagination plan + the workbook sheet it belongs to.
struct PlanEntry {
    sheet_idx: usize,
    plan: Rc<grid::SheetPlan>,
}

/// Where a flat streamed page lives in the plans, and whether its cells have
/// been materialized into the shared `sml_pages` yet.
struct PageSlot {
    plan: usize,
    page: usize,
    filled: bool,
}

/// One matching cell or shape from [`SmlRenderer::search_sheet`] (full-text
/// search): the FLAT page index it lives on (into `sml_pages` / the JS page
/// list), the sheet name (the Excel tab the TS layer selects when navigating
/// across the workbook), and the cell's PAGE-LOCAL pixel rect (the lib.rs facade
/// adds page margins + gutters for a viewport coordinate). A shape has the cell
/// that it is found in.
pub(crate) struct SheetSearchHit {
    pub(crate) flat_page: usize,
    pub(crate) sheet_name: Rc<str>,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
    /// The cell's A1 ref (e.g. `"C7"`) — the identity the painter uses to pick the
    /// ACTIVE match (windowing/merge-invariant; see `render::SearchHighlight`).
    /// Several matches with the same one are shapes and, last, the cell
    /// ([`SmlRenderer::search_at`]).
    pub(crate) ref_a1: String,
    /// CONTENT-space (gutter-exclusive, pre-zoom) grid coordinates of the cell's
    /// top-left — `IndexGeom::col_left(col)` / `row_top(row)` — or of the place in
    /// a shape ([`FoundShape::at`]). These let the
    /// continuous-grid scroller jump to a match: the print-page `x`/`y` above are
    /// laid out on an off-to-the-side print page whose origin has NO relationship
    /// to the continuous grid's content origin, so the grid path must re-source
    /// the position from the row/col rails, not convert the print rect.
    pub(crate) grid_x: f64,
    pub(crate) grid_y: f64,
}

/// A sheet's closed-form geometry + the MDW it was measured with.
pub(crate) struct GeomState {
    pub(crate) geom: IndexGeom,
    pub(crate) mdw: f64,
}

/// The most cells one call of a search names. Each is an object in the page.
pub(crate) const MAX_SEARCH_HITS: usize = 100_000;

/// A search through the texts of some cells, which looks through a long text
/// once for all the cells that show it.
pub(crate) struct CellSearch<'a> {
    needle: &'a str,
    opts: crate::SearchOpts,
    seen: HashMap<(*const u8, *const crate::engine::numfmt::NumberFormat), bool>,
}

impl<'a> CellSearch<'a> {
    /// The cells it is asked about must outlive it ([`model::CellText::key`]).
    pub(crate) fn new(needle: &'a str, opts: crate::SearchOpts) -> Self {
        CellSearch { needle, opts, seen: HashMap::new() }
    }

    pub(crate) fn finds(&mut self, text: &model::CellText) -> bool {
        let look = || crate::find_matches_any(&text.get(), self.needle, self.opts);
        match text.key() {
            Some(key) => *self.seen.entry(key).or_insert_with(look),
            None => look(),
        }
    }
}

/// The most bytes of parts that a workbook has read over again. Any number of
/// sheets and drawings can lead to one part, a hundred bytes each, and each
/// keeps what it reads. Declared: those past this limit are left out.
pub(crate) const MAX_REPEATED_BYTES: usize = 64 * 1024 * 1024;

/// The most bytes of text that a workbook has read to find how high its rows are,
/// about half a second of them. After that the extent of a text is a guess by its
/// length ([`wrap::extent`]).
const MAX_FITTED_BYTES: usize = 64 * 1024 * 1024;

/// Each face that the fonts of `stylesheet` name, those of the formats that rules lay
/// over cells among them, once, after the one of the `normal` font. Then those that only runs
/// name, of shared strings and of the ones in the `sheets`, and the texts of the shapes among
/// the `drawn` objects.
fn font_families(
    normal: &SheetFont,
    stylesheet: &ooxml_sml::types::Stylesheet,
    runs: &RunFonts,
    sheets: &[SheetIndex],
    drawn: &HashMap<String, Rc<[SheetObject]>>,
) -> Vec<String> {
    let of_dxfs = stylesheet.dxfs.iter().flat_map(|l| &l.dxf).filter_map(|dxf| dxf.font.as_deref());
    let named = stylesheet.fonts.iter().flat_map(|l| &l.font).chain(of_dxfs).filter_map(model::face_name);
    let mut of_runs = runs.families();
    of_runs.extend(sheets.iter().flat_map(|sheet| &sheet.run_families).cloned());
    of_runs.sort_unstable();
    let mut of_shapes = BTreeSet::new();
    for objects in drawn.values() {
        objects::faces(objects, &mut |face| {
            of_shapes.insert(face);
        });
    }
    let mut seen = HashSet::new();
    let all = std::iter::once(&*normal.family).chain(named).chain(of_runs.iter().chain(&of_shapes).map(String::as_str));
    all.filter(|n| seen.insert(*n)).map(str::to_string).collect()
}

impl SmlRenderer {
    /// Build a renderer from raw `.xlsx` bytes — Grid v2 lazy load. Parses the
    /// workbook envelope (`Workbook::from_reader` over a `Cursor`), resolves
    /// the workbook's fonts + cell formats + theme + shared strings (all
    /// workbook-global, eager by design), then builds one O(bytes)
    /// [`SheetIndex`] per sheet from its raw XML (`sheet_xml`, the shim's seam).
    /// NO sheet is fully materialized at load.
    ///
    /// MDW measurement is deferred to first geometry use (fonts arrive after
    /// load via `loadFont`), so this constructor needs no `FontCache`.
    pub(crate) fn from_xlsx(bytes: Vec<u8>) -> Result<Self, JsValue> {
        // An ISO Strict workbook is read as the Transitional one that it is translated
        // to. The parser opens none by itself, so there is no need to wait for its error.
        let bytes = downgrade_strict_package(&bytes).unwrap_or(bytes);
        // The Workbook cursor BORROWS the retained bytes (the old
        // `bytes.clone()` copy was pure waste; `Cursor<&[u8]>` is `Read+Seek`).
        // (RULE 4 RETIRED: absolute rels Targets are resolved by the parser
        // itself now — ooxml-opc resolve_part_path — so the straight open
        // handles absolute and relative rels Targets directly.)
        let mut wb = ooxml_sml::workbook::Workbook::from_reader(std::io::Cursor::new(&bytes[..]))
            .map_err(|e| JsValue::from_str(&format!("xlsx parse failed: {e}")))?;

        let normal_font = SheetFont::normal(wb.styles());
        // ONE shared OPC open for the whole load — the theme, SST
        // and drawings self-parses below all read through this
        // handle instead of each re-opening the archive over a fresh copy. An
        // unopenable package hands every site `None` → its own empty-value default
        // (the exact per-site posture the independent opens had).
        let mut opc_pkg = opc::OpcPackage::open(&bytes);
        let book = WorkbookPart::read(opc_pkg.as_mut());

        // Workbook colour context — theme palette via the shared OPC
        // self-parse of the theme part, indexed palette from the stylesheet.
        let theme = read_theme(opc_pkg.as_mut(), &book.path).unwrap_or_default();
        let color_ctx = model::ColorCtx::build(theme_colors(&theme), wb.styles());
        let formats = Rc::new(CellFormats::read(wb.styles(), &normal_font, &color_ctx, &theme, book.date1904));

        // Grid v2: shared strings via the shared OPC handle + the fork's
        // generated `SharedStrings` parser (the lazy path never calls
        // `resolved_sheet`, which was the only SST conduit).
        let shared_strings = parse_workbook_sst(opc_pkg.as_mut(), &book.path, &formats.run_fonts);

        // Per-sheet lazy index (pre-scan + husk parse). `<col>` containment: a
        // sheet whose husk cannot parse even after the <col> repair is dropped
        // with a warning, never failing the workbook (the shim's Layer 1).
        let names: Vec<Rc<str>> = wb.sheet_names().into_iter().map(|s| model::sheet_name(s).into()).collect();
        let raising = if shared_strings.iter().any(CellString::raises) { &shared_strings[..] } else { &[] };
        let (mut indexes, warnings) = index_sheets(names, |i| wb.sheet_xml(i).map_err(|e| e.to_string()), &formats, raising, MAX_REPEATED_BYTES);
        if let Some(pkg) = &mut opc_pkg {
            let styles = table_styles::TableStyles::read(wb.styles(), &formats.dxfs, &color_ctx);
            table::read_tables(pkg, &book, styles, &mut indexes);
            CellLinks::read_targets(pkg, &book, &mut indexes);
            notes::Notes::read(pkg, &book, &mut indexes, &|string| formats.run_fonts.read(string), MAX_REPEATED_BYTES);
        }
        let names: Vec<_> = indexes.iter().map(|index| index.name.clone()).collect();
        for (place, index) in indexes.iter_mut().enumerate() {
            rules::read_rules(index, place, &names, &formats, &color_ctx);
        }

        // Pictures, charts and shapes — the same shared OPC handle
        // (sheet rels → drawing part → xdr anchors → media / chart-part bytes),
        // in the colours, styles and fonts of the workbook theme.
        let common = objects::Common::new(&theme);
        let wd = drawings::parse_workbook_drawings(opc_pkg.as_mut(), &book, &common, MAX_REPEATED_BYTES);
        // NOTE: the original bytes are NOT retained — every OPC self-parse
        // (theme, SST, drawings) happens above through the one
        // shared `OpcPackage`, so nothing reads the bytes after
        // load.
        let mut renderer = SmlRenderer {
            indexes,
            book,
            shared_strings,
            drawings: wd.objects,
            images: wd.images,
            chart_parts: wd.chart_parts,
            normal_font,
            formats,
            font_families: Vec::new(),
            color_ctx,
            warnings,
            page_box: PageBox::default(),
            geoms: RefCell::new(HashMap::new()),
            chunks: RefCell::new(window::ChunkStore::new(window::CHUNK_CAPACITY)),
            ruled: RefCell::default(),
            found: RefCell::default(),
            now: Cell::new(None),
            plans: RefCell::new(Vec::new()),
            page_map: RefCell::new(Vec::new()),
            found_shapes: RefCell::default(),
            active_shape: RefCell::default(),
            last_place: RefCell::default(),
        };
        if let Some(pkg) = &mut opc_pkg {
            renderer.read_attached(pkg, &common, MAX_REPEATED_BYTES);
        }
        let SmlRenderer { normal_font, formats, indexes, drawings, .. } = &renderer;
        renderer.font_families = font_families(normal_font, wb.styles(), &formats.run_fonts, indexes, drawings);
        Ok(renderer)
    }

    /// Tell it the time, which formulas can ask for. It is that until it is told again.
    pub(crate) fn set_now(&self, now: crate::field::DateTime) {
        self.now.set(Some(model::serial_of(now, self.formats.date1904)));
        self.found.borrow_mut().clear();
    }

    /// The print-page box (px). The Viewer mirrors this into its shared
    /// `page_size` so `pageSize()` returns the SML print-page geometry.
    pub(crate) fn page_box(&self) -> PageBox {
        self.page_box
    }

    /// Whether the sheet can be seen (§18.2.19 `@state`): it can where the workbook
    /// does not say.
    pub(crate) fn sheet_state(&self, sheet_idx: usize) -> SheetState {
        let listed = self.indexes.get(sheet_idx).and_then(|index| self.book.sheets.get(index.place));
        listed.and_then(|sheet| sheet.state).unwrap_or(SheetState::Visible)
    }

    /// The colour of the sheet's tab (§18.3.1.93) as `#RRGGBB`, if it has one.
    pub(crate) fn tab_color(&self, sheet_idx: usize) -> Option<String> {
        self.color_ctx.resolve(self.indexes.get(sheet_idx)?.tab_color.as_deref()?)
    }

    /// The sheet that the workbook opens on: the one that it was saved on (§18.2.30
    /// `@activeTab`), and the first one that can be seen where that one is hidden, cannot
    /// be read or is past the last. Something has to show: a workbook that hides every
    /// sheet opens on the saved one or the first.
    pub(crate) fn active_sheet(&self) -> usize {
        let saved = self.indexes.iter().position(|index| index.place == self.book.active_tab);
        let seen = |&i: &usize| self.sheet_state(i) == SheetState::Visible;
        saved.filter(seen).or_else(|| (0..self.indexes.len()).find(seen)).or(saved).unwrap_or(0)
    }

    /// Whether any sheet was loaded degraded (warnings recorded).
    pub(crate) fn warnings(&self) -> &[SheetWarning] {
        &self.warnings
    }

    /// The picture media bytes collected at load, keyed by sheet-namespaced
    /// image key. The Viewer drains these into its shared `images` map (then JS
    /// decodes them to `ImageBitmap`s). Returns owned pairs (the renderer keeps
    /// none) — mirrors `PmlRenderer::take_images` exactly.
    pub(crate) fn take_images(&mut self) -> Vec<(String, ImageBytes)> {
        std::mem::take(&mut self.images)
    }

    /// The raw chart-part XML collected at load, keyed by the sheet-namespaced
    /// chart key (`chart::sml::{sheetIdx}::{relId}`). The Viewer drains these
    /// into its shared `chart_xml` map so the grid/print paint and the copy
    /// seams (`chartData` / `renderChartToCanvas`) feed the SHARED
    /// `crate::chart` painter — mirrors `PmlRenderer::take_charts` exactly.
    pub(crate) fn take_charts(&mut self) -> Vec<(String, PartBytes)> {
        std::mem::take(&mut self.chart_parts)
    }


    /// Hit-test a page-content coordinate to its cell (formula-bar readout).
    /// `x`/`y` are CONTENT coordinates (caller subtracts the page margins).
    /// Returns (A1 ref, raw value, formatted display text). Static over the
    /// shared pages; a lazy-page caller (lib.rs `cellAt`) runs `ensure_page`
    /// first so a not-yet-painted page resolves through the same per-page
    /// materialization.
    pub(crate) fn cell_at(
        pages: &std::cell::RefCell<Vec<grid::SheetPage>>,
        page_idx: usize,
        x: f64,
        y: f64,
    ) -> Option<(String, String, String)> {
        let pages = pages.borrow();
        let page = pages.get(page_idx)?;
        // The grid content origin is shifted right+down by the header
        // gutters; the painter applied the SAME shift via `gutter_dims`, so
        // subtract it here to map the content coordinate back to a page-local
        // cell box. A click inside the gutter bands lands at negative x/y and
        // matches nothing (no cell box has a negative origin).
        let (row_gutter_w, col_gutter_h) = grid::gutter_dims(page);
        let x = x - row_gutter_w;
        let y = y - col_gutter_h;
        // Last match wins: merged anchors are pushed with expanded extents and
        // should win over any overlap ambiguity at the rails.
        let mut hit = None;
        for c in &page.cells {
            if x >= c.x && x <= c.x + c.w && y >= c.y && y <= c.y + c.h {
                hit = Some(c);
            }
        }
        if let Some(c) = hit {
            return Some((c.ref_a1.clone(), c.value.bar_text().to_string(), c.text.get().into_owned()));
        }
        // No materialized cell box — but an in-rail coordinate is still a CELL,
        // just an empty one (same distinction as `grid_cell_at`: only gutter/
        // outside clicks mean "nothing"). Derive the ref from the page's rails:
        // band k between col_rails[k]..[k+1] is column `first_col + k`; row
        // bands map through `row_numbers` (merged regions never reach here —
        // their expanded anchor box wins the loop above).
        let in_cols = page.col_rails.first().is_some_and(|&l| x >= l)
            && page.col_rails.last().is_some_and(|&r| x <= r);
        let in_rows = page.row_rails.first().is_some_and(|&t| y >= t)
            && page.row_rails.last().is_some_and(|&b| y <= b);
        if in_cols && in_rows {
            let k = page.col_rails.partition_point(|&r| r <= x).saturating_sub(1);
            let j = page.row_rails.partition_point(|&r| r <= y).saturating_sub(1);
            if let Some(&row) = page.row_numbers.get(j) {
                let col = page.first_col + k as u32;
                return Some((
                    format!("{}{}", grid::col_letters(col), row),
                    String::new(),
                    String::new(),
                ));
            }
        }
        None
    }

    /// The index of a sheet that has cells: not that of a chart sheet.
    fn with_cells(&self, sheet_idx: usize) -> Option<&SheetIndex> {
        self.indexes.get(sheet_idx).filter(|index| index.view.chart.is_none())
    }

    /// The page of its own that page `idx` of the document is laid out on. Only a chart
    /// sheet has one, and the others share [`Self::page_box`]. Page 0 is that of the first
    /// sheet before it is laid out, too.
    pub(crate) fn chart_page(&self, idx: usize) -> Option<ChartPage> {
        let plan = self.page_map.borrow().get(idx).map(|slot| slot.plan);
        let sheet = match plan {
            Some(plan) => self.plans.borrow()[plan].sheet_idx,
            None if idx == 0 => 0,
            None => return None,
        };
        self.indexes.get(sheet)?.view.chart
    }

    /// What is drawn on the sheet `idx`.
    fn drawn_on(&self, idx: &SheetIndex) -> &[SheetObject] {
        self.drawings.get(&*idx.name).map_or(&[], |objects| objects)
    }

    /// Ensure the closed-form geometry for `sheet_idx`, built on first use after
    /// the start of a layout. Scroll frames and the pages of paper hit the cache.
    pub(crate) fn ensure_geom(&self, sheet_idx: usize, font_cache: &FontCache) -> Option<Rc<GeomState>> {
        if let Some(g) = self.geoms.borrow().get(&sheet_idx) {
            return Some(g.clone());
        }
        let idx = self.indexes.get(sheet_idx)?;
        let mdw = self.normal_font.digit_px(font_cache);
        // One half is shared out alike, one by the size of the sheets, so that what
        // a sheet gets does not hang on which is seen first.
        let sheets = self.indexes.iter().map(|sheet| sheet.xml.len());
        let half = MAX_FITTED_BYTES as f64 / 2.0;
        let text = half / sheets.len() as f64 + half * idx.xml.len() as f64 / sheets.sum::<usize>() as f64;
        let heights = heights::row_heights(idx, mdw, &self.shared_strings, &self.formats, font_cache, text as usize).into();
        let g = Rc::new(GeomState { geom: idx.geom(heights, mdw, self.drawn_on(idx)), mdw });
        self.geoms.borrow_mut().insert(sheet_idx, g.clone());
        Some(g)
    }

    /// One LRU chunk of materialized rows: cached, or a synthetic-
    /// envelope slice parse on miss. Misses are bounded per window (a viewport
    /// covers 1–2 chunks), so the fill phase stays ms-class.
    fn chunk(&self, sheet_idx: usize, chunk_id: u32) -> Option<Rc<Vec<model::RowData>>> {
        let idx = self.indexes.get(sheet_idx)?;
        Some(self.chunks.borrow_mut().get_or_build((sheet_idx, chunk_id), || {
            let (r0, r1) = window::chunk_rows(chunk_id);
            window::parse_rows_window(idx, r0, r1, &self.shared_strings, &self.formats)
        }))
    }

    /// The chunks covering rows `[r0, r1]` plus the anchor chunks of any merge
    /// region intersecting the window from above (the anchor outside the
    /// materialized window must still paint).
    fn rows_view(&self, sheet_idx: usize, r0: u32, r1: u32) -> window::RowsView {
        let mut ids: Vec<u32> = (window::chunk_of(r0)..=window::chunk_of(r1)).collect();
        if let Some(idx) = self.indexes.get(sheet_idx) {
            for m in idx.merges.within((r0, r0), (1, model::MAX_ADDRESSABLE_COL)) {
                let id = window::chunk_of(m.min_row);
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        let chunks = ids.into_iter().filter_map(|id| self.chunk(sheet_idx, id)).collect();
        window::RowsView::new(chunks)
    }

    /// Build the windowed `SheetPage` for rows `[r0, r1]` (kill-the-void: rails
    /// extend past the sheet extent to `r1`/`extend_to_x`). The full-range,
    /// no-extension call is the v1 equivalence surface the oracles pin.
    pub(crate) fn window_page(
        &self,
        sheet_idx: usize,
        font_cache: &FontCache,
        r0: u32,
        r1: u32,
        extend_to_x: f64,
    ) -> Option<SheetPage> {
        let idx = self.with_cells(sheet_idx)?;
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        let fetch_hi = r1.min(gs.geom.max_row);
        let rows = self.rows_view(sheet_idx, r0, fetch_hi.max(r0));
        Some(window::build_window_page(&window::WindowSpec {
            index: idx,
            geom: &gs.geom,
            mdw: gs.mdw,
            rows: &rows,
            book: self,
            formats: &self.formats,
            r0,
            r1,
            extend_to_x,
        }))
    }

    /// Full extent of a sheet's grid INCLUDING the sticky gutters — the scroll
    /// container's spacer size. Closed-form off the index: the
    /// stamped extent is honored with NO row walk (extent fidelity), content
    /// beyond an understating stamp extends it (dimension-distrust).
    pub(crate) fn grid_extent(&self, sheet_idx: usize, font_cache: &FontCache) -> Option<(f64, f64)> {
        self.ensure_geom(sheet_idx, font_cache).map(|gs| gs.geom.extent_px())
    }

    /// Paint one scroll-window of a sheet's grid (virtual scroller) — Grid v2:
    /// the window's rows materialize from the chunk LRU (hit: same frame;
    /// miss: a bounded ms-class slice parse), geometry is closed-form,
    /// and the void beyond the extent paints as real (empty) grid.
    /// `bitmaps` is the Viewer's shared decoded-image map (pictures).
    ///
    /// `zoom` (zoom-in-grid): the painter works entirely in
    /// CONTENT-space CSS px; zoom is ONE uniform ctx transform around the whole
    /// frame+fill paint (gutters scale too — Excel's headers shrink/grow with
    /// zoom) with the viewport dims divided into content space. `scroll_x`/
    /// `scroll_y` arrive in content space already (the adapter divides), so the
    /// window math below is zoom-blind by construction ([`grid_window`], native-
    /// tested). Canvas text under a 2D scale transform re-rasterizes crisply.
    /// In-process SHIM: apply the zoom transform to the CONCRETE ctx
    /// exactly where it was before, wrap it in a `CanvasPainter`, and relay to
    /// the painter-generic [`Self::paint_grid_into`]. The net ctx mutation
    /// sequence (save → scale → the identical `render::paint_grid_viewport`
    /// calls → restore) is byte-identical to a direct paint on the concrete
    /// ctx, so the in-process grid renders pixel-for-pixel the same.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_grid_viewport(
        &self,
        sheet_idx: usize,
        ctx: &web_sys::CanvasRenderingContext2d,
        scroll_x: f64,
        scroll_y: f64,
        view_w: f64,
        view_h: f64,
        zoom: f64,
        font_cache: &FontCache,
        bitmaps: &RefCell<std::collections::HashMap<String, web_sys::ImageBitmap>>,
        charts: &RefCell<std::collections::HashMap<String, PartBytes>>,
        selected_object: Option<&str>,
        search: Option<&render::SearchHighlight>,
        cell_sel: Option<select::CellSelection>,
    ) -> Result<(), JsValue> {
        // Same defensive clamp the core applies to `zoom` (an undefined/0 from a
        // stale JS caller) — applied here so the concrete `ctx.scale` matches the
        // windowing math's effective zoom EXACTLY (byte-identity).
        let zoom_c = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
        ctx.save();
        let images = bitmaps.borrow();
        let res = ctx.scale(zoom_c, zoom_c).and_then(|_| {
            let painter = crate::engine::paint::CanvasPainter::new(ctx, &images);
            self.paint_grid_into(
                &painter,
                sheet_idx,
                scroll_x,
                scroll_y,
                view_w,
                view_h,
                zoom,
                font_cache,
                &charts.borrow(),
                selected_object,
                search,
                cell_sel,
            )
        });
        ctx.restore();
        res
    }

    /// Painter-generic grid viewport paint (transform-FREE core, so the worker
    /// can replay it). Runs the pure windowing prelude then issues the SINGLE
    /// `render::paint_grid_viewport` call against `p`. The zoom transform is
    /// applied by the CALLER to the surface `p` wraps (the in-process shim
    /// scales the concrete ctx; the worker replay scales the TS ctx) — NOT baked
    /// here, so the recorded stream is zoom-independent content-space CSS px
    /// (scroll baked, no OP_SCALE prefix). `charts` is the already-borrowed
    /// chart-XML map; the dead `_bitmaps` render arg (never read — the painter
    /// owns image resolution) gets an empty map.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_grid_into(
        &self,
        p: &dyn crate::engine::paint::Painter,
        sheet_idx: usize,
        scroll_x: f64,
        scroll_y: f64,
        view_w: f64,
        view_h: f64,
        zoom: f64,
        font_cache: &FontCache,
        charts: &HashMap<String, PartBytes>,
        selected_object: Option<&str>,
        search: Option<&render::SearchHighlight>,
        cell_sel: Option<select::CellSelection>,
    ) -> Result<(), JsValue> {
        let Some(gs) = self.ensure_geom(sheet_idx, font_cache) else {
            return Ok(());
        };
        let geom = &gs.geom;
        // Defensive clamp (an undefined/0 from a stale JS caller must not wedge
        // the paint in an infinite-window state).
        let zoom = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
        // Viewport dims in CONTENT space: at 50% zoom an 800px canvas shows
        // 1600 content px (more rows/cols), at 150% it shows ~533 (fewer).
        let (view_cw, view_ch) = (view_w / zoom, view_h / zoom);
        if self.with_cells(sheet_idx).is_none() {
            let (page, view) = ((geom.content_w, geom.content_h), (scroll_x, scroll_y, view_cw, view_ch));
            crate::chart::with_scheme(self.chart_scheme(), || {
                render::paint_chart_sheet(p, &geom.objects, page, view, font_cache, charts, selected_object, search)
            });
            return Ok(());
        }
        // Cell selection — build the content-space selection paint geometry
        // (byte-identical render when `cell_sel` is None). Merge expansion is
        // applied inside `cell_sel_paint`.
        let csp = cell_sel.and_then(|sel| {
            self.indexes.get(sheet_idx).map(|idx| select::cell_sel_paint(geom, &idx.merges, &sel))
        });
        // The cells just outside have a part in the borders at the rim of the window.
        let reach = render::BORDER_REACH;
        let (r0, r1, win_x1) = grid_window(geom, scroll_x + reach, scroll_y - reach, view_cw, view_ch + 2.0 * reach);
        let Some(page) = self.window_page(sheet_idx, font_cache, r0, r1, win_x1) else {
            return Ok(());
        };
        // Frozen panes (§18.3.1.66, grid view): the pinned-row band page —
        // rows 1..=ySplit clipped to what the viewport can show. Pane-gated:
        // every pane-less sheet takes `None` and paints byte-identically.
        let pane_parts = self.pane_paint_parts(sheet_idx, font_cache, scroll_x, view_cw, view_ch, win_x1);
        let pane_ctx = pane_parts
            .as_ref()
            .map(|(bands, band_page)| render::PaneCtx { bands: *bands, band_page: band_page.as_ref() });
        crate::chart::with_scheme(self.chart_scheme(), || render::paint_grid_viewport(
            p,
            &page,
            geom.gutters(),
            scroll_x,
            scroll_y,
            view_cw,
            view_ch,
            &self.normal_font,
            font_cache,
            &HashMap::new(),
            charts,
            selected_object,
            search,
            csp.as_ref(),
            pane_ctx.as_ref(),
        ))
    }

    /// The frozen-pane PAINT inputs for one viewport frame: the band geometry +
    /// the pinned-row band page (rows `min_row..=ySplit`, clipped to the
    /// viewport's visible band height with the SAME kill-the-void window math
    /// the body uses at zero y scroll). `None` for every pane-less sheet.
    /// Extracted from `paint_grid_viewport` so the native pane paint tests
    /// drive the EXACT production wiring (no web-sys).
    pub(crate) fn pane_paint_parts(
        &self,
        sheet_idx: usize,
        font_cache: &FontCache,
        scroll_x: f64,
        view_cw: f64,
        view_ch: f64,
        win_x1: f64,
    ) -> Option<(pane::PaneBands, Option<SheetPage>)> {
        let bands = self.pane_bands(sheet_idx, font_cache)?;
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        let geom = &gs.geom;
        let band_page = if bands.y_split > 0 {
            let gut_h = geom.gutters().1;
            let band_vis_h = (view_ch - gut_h).max(0.0).min(bands.band_h);
            let (br0, br1, _) = grid_window(geom, scroll_x, 0.0, view_cw, band_vis_h + gut_h);
            let band_r1 = br1.min(bands.y_split.max(geom.min_row));
            self.window_page(sheet_idx, font_cache, br0, band_r1, win_x1)
        } else {
            None
        };
        Some((bands, band_page))
    }

    /// The frozen-pane band geometry for a sheet (§18.3.1.66) — `None` for the
    /// pane-less common case AND for `state="split"` (ignored by design). The
    /// SINGLE source both paint and hit-test consume (the shared quadrant
    /// mapping lives in [`pane::PaneBands`]).
    pub(crate) fn pane_bands(
        &self,
        sheet_idx: usize,
        font_cache: &FontCache,
    ) -> Option<pane::PaneBands> {
        let info = self.indexes.get(sheet_idx)?.pane?;
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        pane::PaneBands::build(&info, &gs.geom)
    }

    /// The grid pane info the TS adapter reads (frozen panes): band sizes in
    /// CONTENT px + the `topLeftCell`-derived initial BODY scroll (absent
    /// topLeftCell → A1 → zero scroll). `None` when the sheet has no frozen
    /// pane — the adapter then changes nothing.
    pub(crate) fn grid_pane_info(
        &self,
        sheet_idx: usize,
        font_cache: &FontCache,
    ) -> Option<(pane::PaneInfo, pane::PaneBands, f64, f64)> {
        let info = self.indexes.get(sheet_idx)?.pane?;
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        let bands = pane::PaneBands::build(&info, &gs.geom)?;
        // topLeftCell names the BODY pane's first visible cell: body content
        // starts at `scroll + band`, so scroll = offset(topLeft) − band (≥ 0).
        let (sx, sy) = match info.top_left {
            Some((row, col)) => {
                let geom = &gs.geom;
                let x = geom
                    .col_left(col.clamp(geom.min_col, geom.max_col + 1))
                    - bands.band_w;
                let y = geom.row_top(row) - bands.band_h;
                (x.max(0.0), y.max(0.0))
            }
            None => (0.0, 0.0),
        };
        Some((info, bands, sx, sy))
    }

    /// Formula-bar hit-test in the continuous grid: viewport coordinates +
    /// scroll offsets → cell. Grid v2: O(log) closed-form x/y→col/row
    /// mapping; content from the row's LRU chunk; a covered merge cell resolves
    /// to its anchor (the expanded-anchor-box behavior of the linear scan).
    ///
    /// All four coordinates are CONTENT-space px. Under grid zoom the
    /// adapter divides its canvas-relative CSS px by the zoom scale before
    /// calling — the engine stays zoom-blind here (the gutter check below
    /// composes: `view_x/z < gut_w  ⇔  view_x < gut_w·z`, the visual gutter).
    pub(crate) fn grid_cell_at(
        &self,
        sheet_idx: usize,
        view_x: f64,
        view_y: f64,
        scroll_x: f64,
        scroll_y: f64,
        font_cache: &FontCache,
    ) -> Option<(String, String, String)> {
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        let at = self.grid_point(sheet_idx, &gs.geom, (view_x, view_y), (scroll_x, scroll_y), font_cache)?;
        self.readout(sheet_idx, grid_cell(&gs.geom, at)?)
    }

    /// The content of the grid that shows at a point of its view, `None` on its headings. A
    /// point in a frozen band shows what is there whatever is scrolled along its axis: the
    /// mapping that the selection hit-test has too.
    fn grid_point(&self, sheet_idx: usize, geom: &IndexGeom, view: (f64, f64), scroll: (f64, f64), font_cache: &FontCache) -> Option<(f64, f64)> {
        let (gw, gh) = geom.gutters();
        if view.0 < gw || view.1 < gh {
            return None;
        }
        let (x, y) = (view.0 - gw, view.1 - gh);
        let (left, top) = self.pane_bands(sheet_idx, font_cache).map_or(scroll, |bands| bands.eff_scroll(x, y, scroll.0, scroll.1));
        Some((x + left, y + top))
    }

    /// What the formula bar says of a cell: its reference, its value and its text.
    pub(crate) fn readout(&self, sheet_idx: usize, (mut row, mut col): (u32, u32)) -> Option<(String, String, String)> {
        let idx = self.with_cells(sheet_idx)?;
        // A covered cell of a merge resolves to the region's anchor (§18.3.1.55
        // — v1's expanded anchor box covered the whole region).
        if let Some(region) = idx.merges.at(row, col) {
            (row, col) = region.first();
        }
        // An IN-BOUNDS coordinate always resolves to its ref. "Your selection
        // is A1 and it's empty" and "no meaningful selection" are different
        // statements — Excel's formula bar makes the distinction, and a
        // consumer formula bar can only make it if we do. The bounds checks
        // above still return None for gutter/outside clicks; from here down,
        // missing DATA means an empty cell, not a missing cell.
        let a1 = format!("{}{}", grid::col_letters(col), row);
        let Some(chunk) = self.chunk(sheet_idx, window::chunk_of(row)) else {
            return Some((a1, String::new(), String::new()));
        };
        let i = chunk.partition_point(|r| r.row < row);
        let Some(rd) = chunk.get(i).filter(|r| r.row == row) else {
            return Some((a1, String::new(), String::new()));
        };
        let Some(cm) = rd.cells.iter().find(|c| c.col == col) else {
            return Some((a1, String::new(), String::new()));
        };
        // A rule can give the cell a number format of its own.
        let at_hand = |other| Some(rd).filter(|_| other == row);
        let ruled = idx.rules.shown_at((row, col), &reads::Reads::new(sheet_idx, &at_hand, self, self.formats.date1904));
        let look = Looks::new(&self.formats, &idx.tables, &idx.rules).of(cm.format, None, &ruled.looks, (row, col));
        Some((a1, cm.value.bar_text().to_string(), cm.text_in(&look, &self.formats).get().into_owned()))
    }

    /// Geometry-only grid hit-test for cell selection.
    /// Content-space viewport coords + scroll offsets → zone/row/col (+ merge
    /// anchor). Resolves purely from the closed-form geometry (cell existence NOT
    /// required), so a drag anchored on an empty cell keeps a valid anchor.
    pub(crate) fn grid_hit_test(
        &self,
        sheet_idx: usize,
        view_x: f64,
        view_y: f64,
        scroll_x: f64,
        scroll_y: f64,
        font_cache: &FontCache,
    ) -> Option<select::GridHit> {
        let idx = self.with_cells(sheet_idx)?;
        let pane = self.pane_bands(sheet_idx, font_cache);
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        Some(select::grid_hit_test(
            &gs.geom, &idx.merges, pane.as_ref(), view_x, view_y, scroll_x, scroll_y,
        ))
    }

    /// Chart-OBJECT hit-test in the continuous grid (xlsx embedded
    /// charts; the SML arm of `docHitTestObject` beside the `docHitTest` cell
    /// arm — the object/text split). Viewport
    /// CONTENT-space coords + content scroll offsets → the chart under the point as
    /// `(chart key, content-space rect x/y/w/h)`, unless something covers it there
    /// ([`PageObject::takes_click`](objects::PageObject::takes_click)): objects paint in
    /// document order, so the LAST hit wins. Frozen panes resolve through
    /// the SAME `eff_scroll` quadrant mapping the cell hit-test uses, so a
    /// chart pinned in a frozen band hits at its pinned position. `None` on a
    /// miss / a gutter point / a chart-less sheet (the common case — one empty
    /// slice iteration).
    pub(crate) fn grid_chart_hit(
        &self,
        sheet_idx: usize,
        view_x: f64,
        view_y: f64,
        scroll_x: f64,
        scroll_y: f64,
        font_cache: &FontCache,
    ) -> Option<(String, f64, f64, f64, f64)> {
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        let geom = &gs.geom;
        if geom.objects.iter().all(|object| object.chart().is_none()) {
            return None;
        }
        let (x, y) = self.grid_point(sheet_idx, geom, (view_x, view_y), (scroll_x, scroll_y), font_cache)?;
        let topmost = geom.objects.iter().rev().find(|object| object.takes_click(x, y))?;
        let (x, y, w, h) = topmost.frame;
        Some((topmost.chart()?.to_string(), x, y, w, h))
    }

    /// The link that a click on the grid follows, by the point in its view and how far the
    /// content is scrolled: that of the words, the shape or the picture there, else that of
    /// the cell if no object covers it.
    pub(crate) fn grid_link_at(&self, sheet_idx: usize, view: (f64, f64), scroll: (f64, f64), font_cache: &FontCache) -> Option<Rc<str>> {
        let gs = self.ensure_geom(sheet_idx, font_cache)?;
        let at = self.grid_point(sheet_idx, &gs.geom, view, scroll, font_cache)?;
        match objects::link_at(&gs.geom.objects, at, font_cache) {
            Some(link) => self.settled(sheet_idx, link?),
            None => self.link_of_cell(sheet_idx, grid_cell(&gs.geom, at)?),
        }
    }

    /// [`Self::grid_link_at`] for a point of page `page_idx`, whose content begins at
    /// `origin` but for a [`Self::chart_page`].
    pub(crate) fn page_link_at(&self, page_idx: usize, sml_pages: &RefCell<Vec<SheetPage>>, origin: (f64, f64), at: (f64, f64), font_cache: &FontCache) -> Option<Rc<str>> {
        self.ensure_page(page_idx, sml_pages);
        let sheet_idx = self.plans.borrow()[self.page_map.borrow().get(page_idx)?.plan].sheet_idx;
        let (x, y) = {
            let pages = sml_pages.borrow();
            let page = pages.get(page_idx)?;
            let origin = page.view.chart.map_or(origin, |page| (page.room.0, page.room.1));
            let (x, y) = (at.0 - origin.0, at.1 - origin.1);
            let (gw, gh) = grid::gutter_dims(page);
            let on_grid = (x - gw, y - gh);
            if on_grid.0 < 0.0 || on_grid.1 < 0.0 || on_grid.0 > page.content_w || on_grid.1 > page.content_h {
                return None;
            }
            if let Some(link) = objects::link_at(&page.objects, on_grid, font_cache) {
                return self.settled(sheet_idx, link?);
            }
            (x, y)
        };
        let (cell, ..) = Self::cell_at(sml_pages, page_idx, x, y)?;
        let (col, row) = model::parse_a1(&cell)?;
        self.link_of_cell(sheet_idx, (row, col))
    }

    /// The DISPLAY px of chart `key` (its content-space anchor box) — the
    /// basis for the copy raster (`chartData`'s `wPx`/`hPx`, the exact WML
    /// `object_outline_rects` role). Scans each sheet's closed-form geometry;
    /// sheets are few and geoms cache, so this is cheap. `None` when no sheet
    /// places the key.
    pub(crate) fn chart_display_px(&self, key: &str, font_cache: &FontCache) -> Option<(f64, f64)> {
        for i in 0..self.indexes.len() {
            let Some(gs) = self.ensure_geom(i, font_cache) else { continue };
            if let Some(chart) = gs.geom.objects.iter().find(|object| object.chart() == Some(key)) {
                return Some((chart.frame.2, chart.frame.3));
            }
        }
        None
    }

    /// The USED-EXTENT box a header click selects. Keyed
    /// off `content_bounds` (the tight cell-bearing box), NOT the stamped/effective
    /// range (which honors `<dimension>` for scrollbar fidelity — the phantom "1M
    /// rows, 1% populated" case). An empty sheet falls back to the effective range
    /// (a real default grid), so a header click always yields a sane rect.
    pub(crate) fn content_bounds(&self, sheet_idx: usize) -> Option<(u32, u32, u32, u32)> {
        let idx = self.with_cells(sheet_idx)?;
        Some(idx.content_bounds.unwrap_or_else(|| idx.effective_range()))
    }

    /// Extract the cells in `sel` (INDEX-RANGE walk, hidden cells
    /// INCLUDED, as Excel copies them) into a flavor-neutral [`select::CellFragment`]
    /// with the copy cap. ONE synchronous pass over the AREA-CLAMPED rect,
    /// counting rows + bytes and early-exiting at the caps of [`select`]
    /// (TRUNCATE + signal — no silent clip). Merges expand; model-less cells
    /// emit empty strings; covered merge cells are marked so TSV keeps them (empty
    /// column) while the HTML `<table>` skips them under the anchor's span.
    pub(crate) fn extract_cell_range(
        &self,
        sheet_idx: usize,
        sel: select::CellRange,
        font_cache: &FontCache,
    ) -> Option<select::CellFragment> {
        self.extract_cell_range_capped(
            sheet_idx,
            sel,
            font_cache,
            select::MAX_COPY_ROWS,
            select::MAX_COPY_BYTES,
        )
    }

    /// The capped extraction walk. A row that would cross the byte cap is left
    /// out whole, the first one from the cell that would. The public
    /// [`extract_cell_range`] passes the
    /// production ceilings; tests inject tiny caps to exercise the truncation
    /// branches (byte cap, rowspan clamp) without 8MB / 50k-row fixtures.
    pub(crate) fn extract_cell_range_capped(
        &self,
        sheet_idx: usize,
        sel: select::CellRange,
        font_cache: &FontCache,
        max_rows: u32,
        max_bytes: usize,
    ) -> Option<select::CellFragment> {
        use select::{CellFragment, CellOut};
        // ensure_geom is not strictly needed for the walk, but a missing sheet is
        // the same None as every other accessor (and keeps the LRU warm/shared).
        let _ = self.ensure_geom(sheet_idx, font_cache)?;
        let idx = self.with_cells(sheet_idx)?;
        let rng = select::expand_for_merges(sel, &idx.merges);
        let (r0, c0, r1, c1) = (rng.r0, rng.c0, rng.r1, rng.c1);

        let mut regions = merges::Walk::new(idx.merges.within((r0, r1), (c0, c1)));

        let total_rows = r1 - r0 + 1;
        let width = c1 - c0 + 1;
        let max_rows = max_rows.min((select::MAX_COPY_CELLS / width).max(1));
        let blank: Rc<str> = "".into();
        let mut rows_out: Vec<Vec<CellOut>> = Vec::new();
        let mut bytes = 0usize;
        let mut reason: Option<&'static str> = None;
        // Reuse the LRU chunk across consecutive rows in the same chunk.
        let mut cur_chunk_id: Option<u32> = None;
        let mut cur_chunk: Option<std::rc::Rc<Vec<model::RowData>>> = None;

        for r in r0..=r1 {
            if rows_out.len() as u32 >= max_rows {
                reason = Some("rows");
                break;
            }
            let cid = window::chunk_of(r);
            if cur_chunk_id != Some(cid) {
                cur_chunk = self.chunk(sheet_idx, cid);
                cur_chunk_id = Some(cid);
            }

            let cell = |covered| CellOut { display: blank.clone(), rowspan: 1, colspan: 1, covered };
            let mut cells_out = vec![cell(false); width as usize];
            // The rect holds whole regions, so each lies inside its columns.
            for m in regions.over_row(r) {
                let place = (m.min_col - c0) as usize..=(m.max_col - c0) as usize;
                cells_out[place.clone()].fill(cell(true));
                if r == m.min_row {
                    let spans = (m.max_row - m.min_row + 1, m.max_col - m.min_col + 1);
                    cells_out[*place.start()] = CellOut { rowspan: spans.0, colspan: spans.1, ..cell(false) };
                }
            }

            let row = cur_chunk.as_ref().and_then(|ch| {
                let i = ch.partition_point(|x| x.row < r);
                ch.get(i).filter(|x| x.row == r)
            });
            bytes += width as usize;
            for cm in row.iter().flat_map(|rd| &rd.cells).filter(|cm| (c0..=c1).contains(&cm.col)) {
                let cell = &mut cells_out[(cm.col - c0) as usize];
                // Of two cells with one address, the first that shows something.
                if cell.covered || !cell.display.is_empty() {
                    continue;
                }
                let text = cm.text.to_shared();
                if bytes + text.len() > max_bytes {
                    reason = Some("bytes");
                    break;
                }
                bytes += text.len();
                cell.display = text;
            }
            if reason.is_none() || rows_out.is_empty() {
                rows_out.push(cells_out);
            }
            if reason.is_some() || bytes > max_bytes {
                reason = Some("bytes");
                break;
            }
        }
        let truncated = reason.is_some();

        // On cap-truncation, clamp each emitted anchor's rowspan to the rows
        // actually emitted below it: a vertical merge straddling the truncation
        // boundary would otherwise emit an over-spanning <td> (rowspan reaching
        // past the last emitted row). No-op when not truncated — the rect was
        // merge-expanded, so it always contains whole merges.
        if truncated {
            let n = rows_out.len() as u32;
            for (li, row) in rows_out.iter_mut().enumerate() {
                let max_rs = n - li as u32; // rows remaining, this row inclusive
                for cell in row.iter_mut() {
                    if cell.rowspan > max_rs {
                        cell.rowspan = max_rs;
                    }
                }
            }
        }

        Some(CellFragment { row_count: rows_out.len() as u32, rows: rows_out, total_rows, truncated, reason })
    }

    #[cfg(test)]
    pub(crate) fn normal_font(&self) -> &SheetFont {
        &self.normal_font
    }

    /// Every font family the workbook can paint with: the Normal style's plus
    /// each stylesheet `<font><name>` (per-cell fonts), those of runs and of shapes. Feeds the JS
    /// font plan via `fontFamiliesUsed` so substitutes load BEFORE layout —
    /// without this the xlsx path shaped with estimates and painted a system
    /// fallback.
    pub(crate) fn font_families(&self) -> Vec<String> {
        self.font_families.clone()
    }

    /// Compute sheet `i`'s lazy pagination PLAN — pure metadata math off the
    /// [`SheetIndex`] (the heights of the grid, col runs, the §18.3.1.63 downThenOver walk over numbers): NO cell
    /// parsing. The plan's range is the value-bearing print clip; its
    /// page boundaries are identical to the eager `paginate`'s because BOTH
    /// run [`grid::plan_pages`] over the same heights (`print_range` folds
    /// every `@ht` row into the clip, so the exception set is the model's).
    pub(crate) fn sheet_plan(&self, i: usize, font_cache: &FontCache) -> Option<grid::SheetPlan> {
        let idx = self.indexes.get(i)?;
        let dims = window::print_range(idx);
        let gs = self.ensure_geom(i, font_cache)?;
        let col_px = |c: u32| idx.col_px(c, gs.mdw);
        Some(grid::plan_pages(
            grid::PlanInput {
                name: idx.name.clone(),
                formats: self.formats.clone(),
                view: idx.view,
                dims,
                heights: gs.geom.heights.clone(),
                columns: idx.col_runs.clone(),
                col_px: &col_px,
                objects: self.drawn_on(idx),
                merges: idx.merges.clone(),
                tables: idx.tables.clone(),
                rules: idx.rules.clone(),
            },
            self.page_box,
        ))
    }

    /// Materialize the cells of streamed page `idx` into the shared
    /// `sml_pages` slot, if it is still a skeleton (a page's cells
    /// materialize through the chunk path when it becomes visible). The page's row
    /// range resolves through the SAME chunk LRU the grid view uses, and the
    /// filled `SheetPage` replaces the skeleton in place — the per-page
    /// geometry cache, keyed by page. Idempotent and cheap on repaints.
    pub(crate) fn ensure_page(&self, idx: usize, sml_pages: &RefCell<Vec<SheetPage>>) {
        let (plan_idx, page_no) = {
            let map = self.page_map.borrow();
            match map.get(idx) {
                Some(s) if !s.filled => (s.plan, s.page),
                // Already filled, or no plan entry (a doc mid-switch): no-op.
                _ => return,
            }
        };
        let (sheet_idx, plan) = {
            let plans = self.plans.borrow();
            let e = &plans[plan_idx];
            (e.sheet_idx, e.plan.clone())
        };
        let page = self.plan_page(sheet_idx, &plan, page_no);
        {
            let mut pages = sml_pages.borrow_mut();
            let Some(slot) = pages.get_mut(idx) else { return };
            *slot = page;
        }
        self.page_map.borrow_mut()[idx].filled = true;
    }

    /// Page `page_no` of the sheet's `plan` with its cells.
    fn plan_page(&self, sheet_idx: usize, plan: &grid::SheetPlan, page_no: usize) -> SheetPage {
        let pp = &plan.pages[page_no];
        let rows = self.rows_view(sheet_idx, pp.r0, pp.r1);
        grid::fill_plan_page(plan, page_no, |r| rows.lookup(r), self)
    }

    /// Materialize sheet `i`'s [`SheetModel`] over its PRINT range (the
    /// value-bearing clip): rows arrive via ONE synthetic-envelope window parse
    /// covering the clipped range; everything else is husk metadata. Where the
    /// clip equals the v1 used range (every truthful fixture), the model — and
    /// therefore `paginate`'s pages — is IDENTICAL to the old eager build (the
    /// pinned paged baselines verify this). Test oracle for the lazy plan+fill
    /// path (`run_layout` + `ensure_page` no longer route through it).
    pub(crate) fn materialize_model(&self, i: usize, font_cache: &FontCache) -> Option<SheetModel> {
        let idx = self.indexes.get(i)?;
        let dims = window::print_range(idx);
        let rows = match dims {
            Some((r0, _, r1, _)) => window::parse_rows_window(idx, r0, r1, &self.shared_strings, &self.formats),
            None => Vec::new(),
        };
        Some(SheetModel {
            name: idx.name.to_string(),
            dimensions: dims,
            rows,
            formats: self.formats.clone(),
            col_runs: idx.col_runs.clone(),
            heights: self.ensure_geom(i, font_cache)?.geom.heights.clone(),
            default_col_width: idx.default_col_width,
            view: idx.view,
            mdw: self.normal_font.digit_px(font_cache),
            col_widths_degraded: idx.col_widths_degraded,
            merges: idx.merges.clone(),
            tables: idx.tables.clone(),
            rules: idx.rules.clone(),
            objects: self.drawn_on(idx).into(),
        })
    }

    /// Paginate every sheet into a flat `Vec<SheetPage>` (sheets concatenated in
    /// index order) — Grid v2: each sheet's model materializes lazily over its
    /// print range. Pure; the geometry the native tests pin.
    pub(crate) fn paginate_all(&self, font_cache: &FontCache) -> Vec<SheetPage> {
        let mut out = Vec::new();
        for i in 0..self.indexes.len() {
            if let Some(model) = self.materialize_model(i, font_cache) {
                out.extend(paginate(&model, self.page_box, self));
            }
        }
        out
    }

    /// Stream-paginate the workbook into the Viewer's SHARED `sml_pages`, firing
    /// `on_page` per page and honoring `layout_gen` for abort (option-A borrowed
    /// shared state — the renderer never holds a back-reference to `Viewer`).
    ///
    /// Mirrors `WmlRenderer`'s streaming contract: clears the shared page vec,
    /// pushes each `SheetPage`, fires the page-ready callback, and yields to the
    /// event loop between pages. Re-checks `layout_gen` after each yield so a
    /// concurrent document switch (`abortLayout` bumps the gen) bails cleanly
    /// without holding a borrow across the await (which would alias the RefCell).
    pub(crate) async fn run_layout(
        &self,
        sml_pages: &RefCell<Vec<SheetPage>>,
        layout_gen: &Cell<u64>,
        font_cache: &FontCache,
        mut on_page: impl FnMut(u32) -> Result<(), JsValue>,
    ) -> Result<u32, JsValue> {
        let my_gen = layout_gen.get();
        sml_pages.borrow_mut().clear();
        self.plans.borrow_mut().clear();
        self.page_map.borrow_mut().clear();
        // Other fonts may be loaded than when it was measured.
        self.geoms.borrow_mut().clear();

        // Grid v2 LAZY pagination: page row-ranges and column bands are
        // pure metadata math off the SheetIndex (`sheet_plan` — the
        // §18.3.1.63 walk over numbers, not cells). NO cell parsing happens
        // here: the streamed pages are skeletons whose cells materialize via
        // the chunk path when a page is first painted (`ensure_page`).
        // The main thread never owns O(print-range) parse work at load — a
        // 1M-row print range streams ~20k metadata pages in milliseconds.
        let mut count: u32 = 0;
        'sheets: for i in 0..self.indexes.len() {
            let Some(mut plan) = self.sheet_plan(i, font_cache) else { continue };
            // A sheet without a page would lose its tab.
            plan.pages.truncate(grid::MAX_PAGES.saturating_sub(count as usize).max(1));
            let plan = Rc::new(plan);
            let plan_idx = {
                let mut plans = self.plans.borrow_mut();
                plans.push(PlanEntry { sheet_idx: i, plan: plan.clone() });
                plans.len() - 1
            };
            // Yield cadence: pages are metadata-cheap, so the batch scales with
            // the sheet's page count to bound a huge workbook at ~64 yields per
            // sheet (the page-ready callback still fires per page).
            //
            // An earlier floor of 8 amortised a CLAMPED `setTimeout` yield
            // across 8 pages (~4.4 ms/page, an estimate, not re-measured). A
            // yield is now a MessageChannel round trip, which is not clamped,
            // so that floor would buy nothing and cost abortability — a small
            // sheet would be up to 8 pages less abortable than it needs to be.
            // Floor of 1: yield per page
            // below 64 pages, which is ≤ ~1 ms of yield for the whole sheet.
            let yield_batch = (plan.pages.len() as u32 / 64).max(1);
            for p in 0..plan.pages.len() {
                // Abort if a new document started loading (gen bumped). Never
                // hold a borrow across the await; we only read the Cell here.
                if layout_gen.get() != my_gen {
                    break 'sheets;
                }
                let idx = {
                    let mut pages = sml_pages.borrow_mut();
                    pages.push(plan.skeleton_page(p));
                    pages.len() as u32 - 1
                };
                self.page_map.borrow_mut().push(PageSlot { plan: plan_idx, page: p, filled: false });
                on_page(idx)?;
                count = idx + 1;
                if count.is_multiple_of(yield_batch) {
                    crate::yield_to_browser().await;
                    if layout_gen.get() != my_gen {
                        break 'sheets;
                    }
                }
            }
            // Yield at least once per sheet so a huge workbook stays abortable.
            crate::yield_to_browser().await;
            if layout_gen.get() != my_gen {
                break;
            }
        }
        Ok(count)
    }

    /// Full-text search over ONE sheet's CELL MODEL
    /// — the key SML perf lever: matching reads the resolved cell strings via the
    /// chunk LRU (the SAME cache paint uses, so already-scrolled chunks are free
    /// and matches are byte-identical to painted cells), NOT the laid-out pages.
    /// NO non-matching page is materialized: locating a hit's page uses the
    /// metadata-only plan (`sheet_plan`, a pure number walk), and only the
    /// matching cell's page is laid out (one off-to-the-side `fill_plan_page`) to
    /// resolve the page-local rect. `sml_pages`/`ensure_page` are never touched,
    /// so the streamed page vec stays as lazy as before the search.
    ///
    /// Returns one [`SheetSearchHit`] per matching cell and shape, row by row; a
    /// shape is before the cell that it is found in. Declared, and not how Excel
    /// goes, which looks for the text of shapes only where it is asked to. A hit has
    /// the FLAT page index
    /// (into the Viewer's `sml_pages` / the JS page list), the sheet name, and
    /// the cell's page-local pixel rect (origin relative to the band; the facade
    /// adds page margins + gutters for a viewport coordinate, exactly as
    /// `cell_at` does in reverse). Whole-cell granularity — a cell is one logical
    /// unit (no wrapping), so a match yields exactly one rect.
    /// Full-sheet search (the 4-arg shim — byte-identical to an unwindowed walk).
    /// Kept stable for the native tests + the per-sheet benchmark.
    pub(crate) fn search_sheet(
        &self,
        sheet_idx: usize,
        needle: &str,
        opts: crate::SearchOpts,
        font_cache: &FontCache,
    ) -> Vec<SheetSearchHit> {
        self.search_sheet_window(sheet_idx, needle, opts, font_cache, None)
    }

    /// Windowed search core. `row_window = Some((r0, r1))` searches the
    /// HALF-OPEN 1-based row range `[r0, r1)` only; `None` = the whole sheet.
    /// Disjoint windows partition the sheet with NO double-count: each emitted
    /// row falls in exactly one window (the `rd.row` trim below drops chunk-edge
    /// rows outside `[r_lo, r_hi]`). The TS plugin drives row windows per tick so a
    /// huge sheet streams + can abort mid-sheet between windows.
    pub(crate) fn search_sheet_window(
        &self,
        sheet_idx: usize,
        needle: &str,
        opts: crate::SearchOpts,
        font_cache: &FontCache,
        row_window: Option<(u32, u32)>,
    ) -> Vec<SheetSearchHit> {
        let mut out = Vec::new();
        if needle.is_empty() {
            return out;
        }
        let Some(idx) = self.indexes.get(sheet_idx) else { return out };
        let name = idx.name.clone();
        // The flat-page offset of this sheet = Σ earlier plans' page counts (pages
        // stream in plan order, sheets concatenated; a skipped sheet has no plan
        // and contributes nothing). Reuse the plans `run_layout` already built;
        // fall back to a fresh `sheet_plan` if search runs before layout.
        let plan = {
            let plans = self.plans.borrow();
            plans.iter().find(|e| e.sheet_idx == sheet_idx).map(|e| e.plan.clone())
        };
        let plan = match plan {
            Some(p) => p,
            None => match self.sheet_plan(sheet_idx, font_cache) {
                Some(p) => Rc::new(p),
                None => return out,
            },
        };
        let first_flat_page = self.first_page(sheet_idx);
        // Walk the sheet's chunks (the SAME LRU paint uses) and substring-match
        // each resolved cell string. Only chunks that actually contain rows are
        // parsed (sparse-safe); other sheets are never touched.
        let Some(gs) = self.ensure_geom(sheet_idx, font_cache) else { return out };
        let max_row = gs.geom.max_row;
        // Clamp the requested window to [1, max_row]; `r_hi` is INCLUSIVE (the
        // half-open `r1` exclusive end → `r1 - 1`).
        let r_lo = row_window.map(|(a, _)| a).unwrap_or(1).max(1);
        let r_hi = row_window.map(|(_, b)| b.saturating_sub(1)).unwrap_or(max_row).min(max_row);
        let shapes = self.shapes_with(sheet_idx, &gs.geom, needle, opts, font_cache);
        // Each shape is in one row, so in one window. A chart sheet has no rows and is
        // looked through at once.
        let mut shapes = shapes.iter().filter(|shape| max_row == 0 || (r_lo..=r_hi).contains(&shape.cell.0)).peekable();
        let at_shape = |shape: &ShapeHit| {
            let (row, col) = shape.cell;
            let (grid_x, grid_y) = shape.found.at;
            SheetSearchHit { grid_x, grid_y, ..self.locate_cell(&plan, first_flat_page, &name, row, col, (0.0, 0.0)) }
        };
        if r_lo > r_hi {
            out.extend(shapes.take(MAX_SEARCH_HITS).map(at_shape));
            return out;
        }
        let mut chunk_id = window::chunk_of(r_lo);
        let last_chunk = window::chunk_of(r_hi.max(1));
        while chunk_id <= last_chunk {
            if let Some(chunk) = self.chunk(sheet_idx, chunk_id) {
                let mut search = CellSearch::new(needle, opts);
                for rd in chunk.iter() {
                    // Trim chunk-edge rows outside the window so disjoint windows
                    // never double-count a row a shared boundary chunk holds.
                    if rd.row < r_lo || rd.row > r_hi {
                        continue;
                    }
                    // HIDDEN rows are skipped (Excel Find's default searches
                    // visible cells only); the match count reflects it.
                    if rd.hidden {
                        continue;
                    }
                    for cm in &rd.cells {
                        // Cells in HIDDEN columns are skipped too.
                        if idx.col_hidden(cm.col) {
                            continue;
                        }
                        // Cell-level match: a contains-check, NOT the full ranges Vec.
                        // find_matches allocated O(occurrences) per cell just to test
                        // emptiness — pathological on the huge SQL-log cells.
                        if search.finds(&cm.text) {
                            while let Some(shape) = shapes.next_if(|shape| shape.cell <= (rd.row, cm.col)) {
                                out.push(at_shape(shape));
                            }
                            if out.len() >= MAX_SEARCH_HITS {
                                out.truncate(MAX_SEARCH_HITS);
                                return out;
                            }
                            let at = (gs.geom.col_left(cm.col), gs.geom.row_top(rd.row));
                            out.push(self.locate_cell(&plan, first_flat_page, &name, rd.row, cm.col, at));
                        }
                    }
                }
            }
            chunk_id += 1;
        }
        out.extend(shapes.map(at_shape));
        out.truncate(MAX_SEARCH_HITS);
        out
    }

    /// The shapes on the sheet, laid out as in `geom`, whose text has `needle`, by the cell
    /// that each is found in.
    fn shapes_with(&self, sheet_idx: usize, geom: &IndexGeom, needle: &str, opts: crate::SearchOpts, font_cache: &FontCache) -> Rc<[ShapeHit]> {
        if geom.objects.is_empty() {
            return Rc::default();
        }
        let mut last = self.found_shapes.borrow_mut();
        if last.needle != needle || !last.opts.same_text(&opts) {
            *last = FoundShapes { needle: needle.to_string(), opts, sheets: HashMap::new() };
        }
        if let Some((_, hits)) = last.sheets.get(&sheet_idx).filter(|(objects, _)| Rc::ptr_eq(objects, &geom.objects)) {
            return hits.clone();
        }
        let hits = objects::find(&geom.objects, needle, opts, font_cache).map(|found| {
            let (x, y) = found.at;
            let cell = if geom.max_row == 0 { (1, 1) } else { (geom.row_at_y(y), geom.col_at_x(x)) };
            ShapeHit { cell, found }
        });
        let mut hits: Vec<ShapeHit> = hits.collect();
        hits.sort_by_key(|hit| hit.cell);
        let hits: Rc<[ShapeHit]> = hits.into();
        last.sheets.insert(sheet_idx, (geom.objects.clone(), hits.clone()));
        hits
    }

    /// Say which match the reader is at: the one with `before` others before it among those
    /// that [`Self::search_sheet`] finds in the cell `ref_a1`. `None` is at none. Returns
    /// whether it is a shape.
    pub(crate) fn search_at(&self, at: Option<(usize, &str, usize)>, needle: &str, opts: crate::SearchOpts, font_cache: &FontCache) -> bool {
        let shape = at.and_then(|(sheet, ref_a1, before)| {
            let (col, row) = model::parse_a1(ref_a1)?;
            let gs = self.ensure_geom(sheet, font_cache)?;
            let hits = self.shapes_with(sheet, &gs.geom, needle, opts, font_cache);
            let hit = hits.iter().filter(|hit| hit.cell == (row, col)).nth(before)?;
            Some(hit.found.shape.clone())
        });
        let is_shape = shape.is_some();
        *self.active_shape.borrow_mut() = shape;
        is_shape
    }

    /// The shape that a search is at.
    pub(crate) fn active_shape(&self) -> Option<Rc<Shape>> {
        self.active_shape.borrow().clone()
    }

    /// Build the search hit for a matching cell `(row, col)`. The CONTENT-space
    /// grid coords (`grid_x`/`grid_y`) are always
    /// valid — that is what the continuous grid (the SML default view) + the count
    /// use, so a hit is ALWAYS produced. The print-page rect (`flat_page`/x/y/w/h)
    /// is BEST-EFFORT: laid out from the plan page covering this cell's row AND
    /// column band (one off-to-the-side `fill_plan_page` over the chunk LRU); when
    /// the cell has no print page (beyond the print range) those degrade to the
    /// page origin with a zero rect — harmless, since it can't appear in print view.
    fn locate_cell(
        &self,
        plan: &grid::SheetPlan,
        first_flat_page: usize,
        sheet_name: &Rc<str>,
        row: u32,
        col: u32,
        (grid_x, grid_y): (f64, f64),
    ) -> SheetSearchHit {
        let target = format!("{}{}", grid::col_letters(col), row);
        // O(1) hit: the print rect is DEFERRED. The count + the grid view (the
        // SML default) need only grid_x/grid_y — they
        // never read x/y/w/h. Laying out a whole print page
        // (`fill_plan_page`, cloning ~25-50 rows of cell strings) PER MATCH just to
        // fill that rect would be O(M·page) — a freeze on a huge dense sheet. Instead
        // each match only looks up its `flat_page` in the plan (which
        // `pushHighlight` uses to narrow the wasm paint pass); the exact print rect
        // is resolved LAZILY by `locate_cell_rect` for the single match the user
        // navigates to in Pages view (`resolveSearchRect`). Band-aware page pick
        // (row AND column band) still applies.
        let flat_page = first_flat_page + plan.page_of(row, col).unwrap_or(0);
        SheetSearchHit {
            flat_page,
            sheet_name: sheet_name.clone(),
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            ref_a1: target,
            // CONTENT-space grid place from the row/col rails — the space the
            // continuous-grid scroller (and `grid_cell_at`) work in, NOT the print
            // page's local origin. Gutter-exclusive (the DOM grid adapter adds the
            // sticky gutter itself). Always valid, independent of the print page.
            grid_x,
            grid_y,
        }
    }

    /// LAZY print-rect resolver — the expensive half of cell location,
    /// split out so it runs ONCE for the single match the user navigates to in
    /// Pages view, not per match at search time. Resolves the plan + flat-page
    /// offset (like `search_sheet`), band-aware-picks the print page for (row,col),
    /// lays out THAT page once (`fill_plan_page`) and returns the gutter-shifted
    /// page-local rect + its flat page. `None` beyond the print range (the consumer
    /// falls back to the page origin — harmless, the cell can't be in print view).
    pub(crate) fn locate_cell_rect(
        &self,
        sheet_idx: usize,
        row: u32,
        col: u32,
        font_cache: &FontCache,
    ) -> Option<(usize, f64, f64, f64, f64)> {
        let plan = {
            let plans = self.plans.borrow();
            plans.iter().find(|e| e.sheet_idx == sheet_idx).map(|e| e.plan.clone())
        };
        let plan = match plan {
            Some(p) => p,
            None => Rc::new(self.sheet_plan(sheet_idx, font_cache)?),
        };
        let first_flat_page = self.first_page(sheet_idx);
        let target = format!("{}{}", grid::col_letters(col), row);
        let page_no = plan.page_of(row, col)?;
        let page = self.plan_page(sheet_idx, &plan, page_no);
        let written = page.cells.iter().find(|c| c.ref_a1 == target).map(|c| (c.x, c.y, c.w, c.h));
        // One that the sheet does not write is where its column and its row are.
        let (x, y, w, h) = written.or_else(|| {
            let (i, j) = (col.checked_sub(page.first_col)? as usize, page.row_numbers.iter().position(|&r| r == row)?);
            let (x, y) = (page.col_rails.get(i..=i + 1)?, page.row_rails.get(j..=j + 1)?);
            Some((x[0], y[0], x[1] - x[0], y[1] - y[0]))
        })?;
        let (gut_w, gut_h) = grid::gutter_dims(&page);
        Some((first_flat_page + page_no, gut_w + x, gut_h + y, w, h))
    }

    /// The first of the pages of the document that are those of the sheet, 0 before a layout.
    fn first_page(&self, sheet_idx: usize) -> usize {
        self.plans.borrow().iter().take_while(|e| e.sheet_idx != sheet_idx).map(|e| e.plan.pages.len()).sum()
    }

    /// The sheet index that flat page `flat_page` belongs to, using the same
    /// plan-order flat-page accumulation `search_sheet`/the page stream use. Lets
    /// the continuous-grid paint pass decide whether the active search match (held
    /// by `(flat_page, A1 ref)`) is on the sheet it is painting — the grid is
    /// per-sheet & continuous, so it can't narrow by flat page directly. `None`
    /// when no plan covers the page (search ran before layout).
    pub(crate) fn sheet_of_flat_page(&self, flat_page: usize) -> Option<usize> {
        let plans = self.plans.borrow();
        let mut acc = 0usize;
        for e in plans.iter() {
            let n = e.plan.pages.len();
            if flat_page < acc + n {
                return Some(e.sheet_idx);
            }
            acc += n;
        }
        None
    }

    /// The workbook theme as a chart scheme lookup (`chart::with_scheme`).
    pub(crate) fn chart_scheme(&self) -> impl Fn(&str) -> Option<String> + '_ {
        move |name| self.color_ctx.scheme_color(name)
    }

    /// Workbook colour-resolution context (theme + indexed palettes) — exposed
    /// for the native tests.
    #[cfg(test)]
    pub(crate) fn color_ctx(&self) -> &model::ColorCtx {
        &self.color_ctx
    }

    /// Whether any chunk of `sheet_idx` has been parsed into the LRU — the
    /// model-not-layout search invariant test pins that searching one sheet
    /// never parses ANOTHER sheet's chunks (its cells are never materialized).
    #[cfg(test)]
    pub(crate) fn any_chunk_loaded(&self, sheet_idx: usize) -> bool {
        let max_row = self
            .indexes
            .get(sheet_idx)
            .and_then(window::print_range)
            .map(|(_, _, r1, _)| r1)
            .unwrap_or(1);
        let max = window::chunk_of(max_row.max(1));
        let store = self.chunks.borrow();
        (0..=max).any(|c| store.contains((sheet_idx, c)))
    }

    /// Number of workbook sheets that survived the lazy index build — the
    /// workbook-scope search loops `0..sheet_count` over these. (`indexes` is
    /// `pub(crate)`; this is the named accessor the lib.rs facade reads.)
    pub(crate) fn sheet_count(&self) -> usize {
        self.indexes.len()
    }

    /// Number of materialized chunks in the LRU — the native tests assert the
    /// lazy load path parses NOTHING (skeletons only) until a page is painted.
    #[cfg(test)]
    pub(crate) fn chunk_count(&self) -> usize {
        self.chunks.borrow().len()
    }

    /// Paint page `idx` of the streamed `sml_pages`: all of it, or the rows and the
    /// drawings that show in `clip` ([`render::paint_sheet_page_clipped`]). It is
    /// `page_size` large and has its content at `origin`, but for a [`Self::chart_page`].
    /// A page without cells yet gets them here, from the blocks of rows that the grid
    /// reads too.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_page(
        &self,
        p: &dyn crate::engine::paint::Painter,
        idx: usize,
        sml_pages: &RefCell<Vec<SheetPage>>,
        origin: (f64, f64),
        page_size: (f64, f64),
        font_cache: &FontCache,
        charts: &HashMap<String, PartBytes>,
        clip: Option<&crate::cull::Rect>,
        search: Option<&render::SearchHighlight>,
    ) -> Result<(), JsValue> {
        self.ensure_page(idx, sml_pages);
        let pages = sml_pages.borrow();
        let page = pages.get(idx).ok_or_else(|| JsValue::from_str("page index out of range"))?;
        let own = page.view.chart.map(|page| ((page.room.0, page.room.1), page.paper));
        let ((origin_x, origin_y), (page_w, page_h)) = own.unwrap_or((origin, page_size));
        crate::chart::with_scheme(self.chart_scheme(), || {
            render::paint_sheet_page_clipped(
                p, page, origin_x, origin_y, page_w, page_h, font_cache, &HashMap::new(), charts, clip, search,
            )
        })
    }
}

impl reads::Book for SmlRenderer {
    fn row_size(&self, sheet: usize, row: u32) -> usize {
        self.indexes[sheet].row_xml(row).len()
    }

    fn row_values(&self, sheet: usize, row: u32) -> reads::Values {
        let read = || model::row_values(self.indexes[sheet].row_xml(row), &self.shared_strings, self.formats.date1904).into();
        self.ruled.borrow_mut().get_or_read((sheet, row), read)
    }

    fn found(&self, sheet: usize) -> reads::AllFound {
        if let Some(found) = self.found.borrow().get(&sheet) {
            return found.clone();
        }
        let index = &self.indexes[sheet];
        let found = index.rules.find(index, &self.shared_strings, self, self.formats.date1904);
        self.found.borrow_mut().insert(sheet, found.clone());
        found
    }

    fn now(&self) -> Option<f64> {
        self.now.get()
    }
}

/// Index the sheets called `names`, the XML of each from `sheet_xml`, up to
/// `most_repeated` bytes of sheets that are the same as an earlier one. The rest as
/// [`SheetIndex::build`] has it.
fn index_sheets(
    names: Vec<Rc<str>>,
    mut sheet_xml: impl FnMut(usize) -> Result<Vec<u8>, String>,
    formats: &CellFormats,
    strings: &[CellString],
    most_repeated: usize,
) -> (Vec<SheetIndex>, Vec<SheetWarning>) {
    let mut indexes: Vec<SheetIndex> = Vec::with_capacity(names.len());
    let mut warnings = Vec::new();
    // Sheets are told apart by a hash, taken once two of them have one length.
    let hash = |xml: &[u8]| std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default().hash_one(xml);
    let mut first_of_length: HashMap<usize, usize> = HashMap::new();
    let mut hashes = HashSet::new();
    let mut repeated = 0;
    for (sheet, name) in names.into_iter().enumerate() {
        let index = if repeated > most_repeated {
            Err("too many sheets have the same content".to_string())
        } else {
            sheet_xml(sheet).and_then(|xml| SheetIndex::build(name, xml, formats, strings))
        };
        match index {
            Ok(mut index) => {
                index.place = sheet;
                let first = *first_of_length.entry(index.xml.len()).or_insert(indexes.len());
                if let Some(first) = indexes.get(first) {
                    hashes.insert(hash(&first.xml));
                    if !hashes.insert(hash(&index.xml)) {
                        repeated += index.xml.len();
                    }
                }
                if index.col_widths_degraded {
                    warnings.push(SheetWarning::ColWidthsRepaired { sheet });
                }
                indexes.push(index);
            }
            Err(reason) => warnings.push(SheetWarning::SheetDropped { sheet, reason }),
        }
    }
    (indexes, warnings)
}

/// The cell at a point of the content of the grid, `None` outside of it.
fn grid_cell(geom: &IndexGeom, (x, y): (f64, f64)) -> Option<(u32, u32)> {
    let is_on_it = (0.0..=geom.content_w).contains(&x) && (0.0..=geom.content_h).contains(&y);
    is_on_it.then(|| (geom.row_at_y(y), geom.col_at_x(x)))
}

/// The window a content-space viewport covers: `(r0, r1, win_x1)` — first/last
/// row to materialize rails for, and the content-x the kill-the-void column
/// extension must reach. Pure closed-form math off the index geometry (no
/// materialization, no web-sys), factored out of `paint_grid_viewport` so the
/// zoom-in-grid division (the adapter/painter pass CONTENT-space
/// viewport dims, i.e. CSS px ÷ zoom) is natively testable.
///
/// Window rows: closed-form y→row; past the extent continue at the default row
/// height (kill-the-void), capped at the §18 sheet limit (1,048,576).
pub(crate) fn grid_window(
    geom: &IndexGeom,
    scroll_x: f64,
    scroll_y: f64,
    view_w: f64,
    view_h: f64,
) -> (u32, u32, f64) {
    let (gut_w, gut_h) = geom.gutters();
    let win_y0 = scroll_y.max(0.0);
    let win_y1 = scroll_y + (view_h - gut_h).max(0.0);
    let win_x1 = scroll_x + (view_w - gut_w).max(0.0);
    let r0 = geom.row_at_y(win_y0);
    let r1 = if win_y1 <= geom.content_h || geom.heights.default_px <= 0.0 {
        geom.row_at_y(win_y1)
    } else {
        let extra = ((win_y1 - geom.content_h) / geom.heights.default_px).ceil() as u32;
        (geom.max_row.saturating_add(extra)).min(1_048_576)
    };
    (r0, r1, win_x1)
}

// ─── OPC self-parse: the workbook, its strings and its theme ─────────────────

/// What is taken from the workbook part (§18.2.27) beside what the fork's `Workbook`
/// gives, which drops the state of a sheet and the active tab.
#[derive(Default)]
pub(crate) struct WorkbookPart {
    path: String,
    /// Every sheet it lists (§18.2.20), in the order of the fork's `sheet_names`,
    /// which comes from the same parser. Of these, one that has neither cells nor a chart
    /// (a dialog sheet) or cannot be read has no [`SheetIndex`]: see [`SheetIndex::place`].
    sheets: Vec<ooxml_sml::types::Sheet>,
    /// The place in `sheets` of the one that it was saved on (§18.2.30 `@activeTab`).
    /// A workbook has a view for each of its windows, and the first one counts here.
    active_tab: usize,
    /// Whether its dates count from 1904 (§18.2.28 `@date1904`).
    date1904: bool,
    /// The markup that comes after the list of sheets, the names that the workbook
    /// defines (§18.2.6) among it. Only a link asks for them.
    after_sheets: Box<[u8]>,
}

impl WorkbookPart {
    pub(crate) fn read(pkg: Option<&mut opc::OpcPackage<'_>>) -> Self {
        let Some(pkg) = pkg else { return Self::default() };
        // What the root relationships say, or the usual place.
        let path = pkg.office_document_target();
        let path = path.map_or("xl/workbook.xml".to_string(), |t| t.trim_start_matches('/').to_string());
        let xml = pkg.read_part(&path).unwrap_or_default();
        // Only as far as the list of sheets, if its end is found as it is mostly
        // written: the names that a workbook defines come after it, and there can
        // be hundreds of thousands. The parser takes a part that ends early.
        let sheets_end = xml.windows(9).position(|tag| tag == b"</sheets>");
        let book = parse_root::<ooxml_sml::types::Workbook>(&xml[..sheets_end.unwrap_or(xml.len())]);
        let after_sheets = xml[sheets_end.unwrap_or(0)..].into();
        let Some(book) = book else { return WorkbookPart { path, ..Self::default() } };
        let active_tab = book.book_views.and_then(|views| views.workbook_view.first()?.active_tab);
        let date1904 = book.workbook_pr.and_then(|pr| pr.date1904).unwrap_or(false);
        WorkbookPart { path, sheets: book.sheets.sheet, active_tab: active_tab.unwrap_or(0) as usize, date1904, after_sheets }
    }

    /// The part of the sheet at `place` in [`Self::sheets`], with cells or with a chart.
    fn sheet_part(&self, pkg: &mut opc::OpcPackage<'_>, place: usize) -> Option<String> {
        let id = &self.sheets.get(place)?.id;
        let rels = pkg.rels(&self.path);
        let rel = rels.iter().find(|r| r.id == *id && [REL_WORKSHEET, REL_CHARTSHEET].contains(&&*r.relationship_type))?;
        Some(opc::resolve_target(&self.path, &rel.target))
    }
}

/// Read the root element of a part with the fork's generated parser, as the fork
/// reads its own parts. It goes by the names without their prefix, and passes over an
/// element that the standard does not have there.
fn parse_root<T: ooxml_sml::parsers::FromXml>(xml: &[u8]) -> Option<T> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(std::io::Cursor::new(xml));
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => return T::from_xml(&mut reader, &e, false).ok(),
            Ok(Event::Empty(e)) => return T::from_xml(&mut reader, &e, true).ok(),
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// Relationship type of a worksheet part (workbook rels → `xl/worksheets/sheetN.xml`).
const REL_WORKSHEET: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";

/// Relationship type of a chart sheet part (workbook rels → `xl/chartsheets/sheetN.xml`).
const REL_CHARTSHEET: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartsheet";

/// Relationship type of the shared-strings part (workbook rels →
/// `xl/sharedStrings.xml`). Not among the fork's `rel_type` consts, so spelled
/// here (the shared OFFICE_DOCUMENT/THEME types come from `opc::rel_type`).
const REL_SHARED_STRINGS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";

/// Self-parse the workbook's shared strings (§18.4) through the load's SHARED
/// [`opc::OpcPackage`] (one archive open per document): from the workbook part
/// at `wb_path` by its sharedStrings rel, and parse the part through the fork's
/// GENERATED `SharedStrings::from_xml` (public via `ooxml_sml::parsers` — the
/// same FromXml machinery `parse_worksheet` drives; NO fork changes). String
/// extraction mirrors the fork's `extract_shared_strings` exactly (plain `<t>`
/// or concatenated rich-run `<r>/<t>` texts) so window-materialized cells
/// resolve identically to the eager path's. Any structural miss — including a
/// package that never opened (`None`) — returns an empty SST (shared-string
/// cells then render empty — the same failure shape the fork's own loader
/// has for an unreadable SST part). A string ends where a cell does
/// ([`RunFonts::read`]).
fn parse_workbook_sst(pkg: Option<&mut opc::OpcPackage<'_>>, wb_path: &str, fonts: &RunFonts) -> Vec<CellString> {
    let Some(pkg) = pkg else {
        return Vec::new();
    };
    // Workbook rels → sharedStrings part path. NO conventional fallback here:
    // a workbook without the rel has no shared strings (the common case for
    // generated files), and probing would mask that.
    let Some(sst_path) = pkg
        .rels(wb_path)
        .get_by_type(REL_SHARED_STRINGS)
        .map(|r| opc::resolve_target(wb_path, &r.target))
    else {
        return Vec::new();
    };
    let Some(mut data) = pkg.read_part(&sst_path) else {
        return Vec::new();
    };
    let mut from = 0;
    while let Some((tag, end)) = index::next_tag(&data, from) {
        if index::starts_text(&data[tag..]) {
            text::trim(&mut data, tag, end);
        }
        from = end + 1;
    }

    let Some(sst) = parse_root::<ooxml_sml::types::SharedStrings>(&data) else {
        return Vec::new();
    };
    sst.si.iter().map(|si| fonts.read(si)).collect()
}

/// The workbook's theme part, through the load's SHARED [`opc::OpcPackage`] (the fork's
/// `Workbook` exposes no accessor of it): from the workbook part at `wb_path` by its theme
/// rel, or from the conventional place.
fn read_theme(pkg: Option<&mut opc::OpcPackage<'_>>, wb_path: &str) -> Option<String> {
    let pkg = pkg?;
    let rel = pkg.rels(wb_path).get_by_type(opc::rel_type::THEME).map(|r| opc::resolve_target(wb_path, &r.target));
    pkg.read_part_string(rel.as_deref().unwrap_or("xl/theme/theme1.xml"))
}

/// The colours of a theme part, `xml`: a scan of its `<a:clrScheme>` (§20.1.6.2) via
/// [`crate::engine::color::extract_theme_color_hex`] (handles `srgbClr@val`
/// AND `sysClr@lastClr`).
///
/// Returns the 12 slots in Excel's `color@theme` INDEX order — i.e. with the
/// documented dk1/lt1 + dk2/lt2 SWAP applied (0→lt1, 1→dk1, 2→lt2, 3→dk2,
/// 4-9→accent1-6, 10→hlink, 11→folHlink): Excel writes white title text as
/// `<color theme="0"/>` = background 1 = lt1. Any structural miss (no theme
/// part, garbled rels, no colour in it) leaves the affected slots EMPTY — those colours then
/// resolve to `None` (no theme colour), graceful by construction.
fn theme_colors(xml: &str) -> [String; 12] {
    use crate::engine::color::{extract_theme_color_hex, hex_to_rgb};

    let mut out: [String; 12] = Default::default();
    // clrScheme slot names in Excel `color@theme` index order (the swap).
    const SLOTS: [&str; 12] = [
        "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink",
    ];
    for (i, slot) in SLOTS.iter().enumerate() {
        let open = format!("<a:{slot}");
        if let Some(start) = xml.find(&open) {
            let chunk = &xml[start..];
            if let Some(end) = chunk.find(&format!("</a:{slot}")) {
                // What the file has here is any text at all, and as the colour of a
                // tab it goes out to the app.
                let hex = extract_theme_color_hex(&chunk[..end]).filter(|hex| hex_to_rgb(hex).is_some());
                out[i] = hex.unwrap_or_default();
            }
        }
    }
    out
}

