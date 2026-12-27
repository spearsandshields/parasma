//! `SheetPage` → canvas paint walk.
//!
//! Draws one paginated [`super::grid::SheetPage`] onto a
//! `CanvasRenderingContext2d` through the shared [`crate::engine::paint`] /
//! [`crate::engine::fonts`] seam: gridlines, the cell-box rails, and cell text
//! with §18 *general* alignment (text left / number right / boolean+error
//! centered). This is the one web-sys-touching SML file; everything it consumes
//! (geometry + text + alignment) was produced web-sys-free in [`super::grid`].
//!
//! Spec grounding (ECMA-376 §18):
//!  - §18.3.1.87  `showGridLines` — the conventional gridline color is a
//!    deliberate SIMPLIFICATION (the file may theme it).
//!  - §18 general alignment — the kind of a cell's value says it
//!    ([`CellValue::side`]); the painter just honors the horizontal placement +
//!    a small inset.

use std::cell::{Cell, LazyCell};
use std::collections::HashMap;
use std::iter::{empty, once};
use std::ops::Range;

use ooxml_sml::types::HorizontalAlignment;
use wasm_bindgen::JsValue;
use web_sys::ImageBitmap;

use crate::chart::ChartPaint;
use crate::cull::Rect;
use crate::engine::border::{stroke_styled, Edge, EdgeSide};
use crate::engine::fonts::{self, FaceCache, FontCache};
use crate::engine::paint::Painter;
use crate::engine::selected::{outline, SelectedObject, OUTLINE_WIDTH_PX};
use crate::engine::transform::{Mat, Xywh};
use crate::engine::units::pt_to_px;

use super::bar::paint_bars;
use super::blank::Alike;
use super::edges::{dashed_part, has_diagonals, CellEdges, Edges};
use super::fill::{paint_fills, CellFill};
use super::filter::Filters;
use super::notes::Notes;
use super::fit;
use super::format::{CellBorders, VAlign};
use super::grid::{col_letters, gutter_dims, visible_bands, visible_cells, PageCell, SheetPage};
use super::icons;
use super::look::Looks;
use super::merges::MergeRegion;
use super::model::{CellValue, HAlign, SheetFont};
use super::objects::{in_view, named, PageObject, Shape, Shown};
use super::page_setup::OnPaper;
use super::sign::{PlacedSign, Sign};
use super::slant;
use super::spark::Sparks;
use super::turn::{self, Bed, Turn, MOST_SLANTED};
use super::wrap::{self, Ends, Line, Rulers, SHORT_TEXT};

/// Conventional Excel gridline gray (§18.3.1.87). SIMPLIFICATION: the file
/// may theme the gridline color (`sheetView@colorId` → palette); we paint the
/// canonical light gray.
const GRIDLINE_COLOR: &str = "#d4d4d4";
/// How wide one is, at the left of a cell and at its top.
pub(super) const GRIDLINE_PX: f64 = 1.0;

/// Header gutter (A/B/C column letters + 1/2/3 row numbers) fill — the Excel
/// light-gray heading band. The separators reuse [`GRIDLINE_COLOR`].
const GUTTER_FILL: &str = "#f0f0f0";

/// Header gutter label text color — near-black, like Excel's heading glyphs.
const GUTTER_TEXT_COLOR: &str = "#3c4043";

/// Header gutter label font size (px). Fixed small heading text.
const GUTTER_FONT_PX: f64 = 11.0;

/// Hidden-range boundary marker (§18.3.1.13/§18.3.1.73 hidden cols/rows): the
/// slightly HEAVIER rule Excel draws in the header gutter where a hidden range
/// sits. Purely geometry-driven — a zero-size rail span exists ONLY when a
/// hidden column/row collapsed it, so hidden-less sheets emit NOTHING
/// (byte-identity; distinct from the freeze line's `#8a8a8a`).
const HIDDEN_MARKER_COLOR: &str = "#9b9b9b";
const HIDDEN_MARKER_WIDTH_PX: f64 = 2.0;

/// Content-space positions of hidden-range boundaries over a rails vec: the
/// collapsed rail where one or more consecutive zero-size spans sit (deduped —
/// a multi-column/row hidden range yields ONE mark).
fn hidden_boundary_marks(rails: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for k in 0..rails.len().saturating_sub(1) {
        if rails[k + 1] <= rails[k] && out.last() != Some(&rails[k]) {
            out.push(rails[k]);
        }
    }
    out
}

/// Horizontal inset of cell text from its box edge, in px. Excel insets text a
/// few px from the gridline; 3px matches the §18.3.1.13 padding intuition and
/// keeps text off the rail. An indent ([`CellFormat::indents`]) comes on top of it.
pub(super) const CELL_TEXT_INSET_PX: f64 = 3.0;

/// White page background so the print-page reads like paper (matches the WML
/// `render_page` prologue).
pub(super) const PAGE_BG: &str = "#ffffff";

/// Search-highlight descriptor for the SML page painter (full-text
/// search): paints a translucent `fill` rect (at `alpha`) over every cell on the
/// page whose text matches `needle`/`opts`. The single ACTIVE match (the cell
/// next/prev focuses) gets the hotter `active_fill`/`active` emphasis, mirroring
/// WML. The active cell is identified by its A1 ref (`active_ref`), which is
/// invariant under the grid's scroll-windowing and merge-covered suppression —
/// unlike a bare enumeration index, which would mis-emphasise after any vertical
/// scroll in the continuous grid view (the default SML view) or when an earlier
/// cell on the page is merge-covered. `active_ref` is `Some` ONLY when the active
/// cell lives on the page being painted (the caller narrows by flat-page index,
/// mirroring WML's `p == idx` page check).
///
/// In the text of a shape it is the words that are painted over, and not the shape.
pub(crate) struct SearchHighlight<'a> {
    pub needle: &'a str,
    pub opts: crate::SearchOpts,
    pub fill: &'a str,
    pub alpha: f64,
    /// Alpha for the focused match (`SEARCH_ACTIVE_ALPHA`).
    pub active: f64,
    /// Fill for the focused match (`SEARCH_ACTIVE_COLOR`).
    pub active_fill: &'a str,
    /// A1 ref of the focused cell, if it lives on THIS page; else `None`.
    pub active_ref: Option<&'a str>,
    /// The focused shape, if it is one and not a cell.
    pub active_shape: Option<&'a Shape>,
}

impl<'a> SearchHighlight<'a> {
    /// The colour of a match and how much it covers.
    pub(super) fn color(&self, is_active: bool) -> (&'a str, f64) {
        if is_active { (self.active_fill, self.active) } else { (self.fill, self.alpha) }
    }
}

/// [`paint_sheet_page_clipped`] without a window, on other paper than the page asks for.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sheet_page(
    p: &dyn Painter,
    page: &SheetPage,
    origin_x: f64,
    origin_y: f64,
    page_w: f64,
    page_h: f64,
    font_cache: &FontCache,
    _bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    search: Option<&SearchHighlight>,
) -> Result<(), JsValue> {
    let room = (origin_x, origin_y, page_w - 2.0 * origin_x, page_h - 2.0 * origin_y);
    let setup = super::page_setup::PageSetup { paper: (page_w, page_h), room, ..Default::default() };
    let on_paper = OnPaper::new(&setup.into());
    paint_sheet_page_clipped(p, &SheetPage { on_paper, ..page.clone() }, font_cache, charts, None, search, None)
}

/// Paint one sheet page onto `p`: all of it, or with a `clip` what shows in it.
/// `charts` is the Viewer's shared chart-XML map (keyed by the
/// sheet-namespaced chart key). `search` highlights the matching cells, and `selected`
/// is the object of the sheet that has a line around it.
///
/// Cells are culled by ROW BAND (whole rows whose y-band intersects the window
/// survive), NOT per-cell — matching the proven `paint_grid_viewport` template:
/// keeping whole rows preserves the per-row spill/clip occupancy `paint_cells`
/// computes (a partial row would break Excel overflow semantics). A merged
/// cell and what is drawn on the sheet cull by their own boxes. Gridlines/gutters are O(rails over
/// the page's used range) chrome → painted unconditionally (the rail count is
/// bounded by the print page, not the whole sheet). The window arrives in
/// PAGE-LOGICAL px (canvas space); it is brought into grid-content space by the
/// scale of the page and the same gutter origin shift the cells use.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sheet_page_clipped(
    p: &dyn Painter,
    page: &SheetPage,
    font_cache: &FontCache,
    charts: &ChartPaint,
    clip: Option<&Rect>,
    search: Option<&SearchHighlight>,
    selected: Option<&SelectedObject>,
) -> Result<(), JsValue> {
    let OnPaper { setup, at, scale } = &page.on_paper;
    let (page_w, page_h) = setup.paper;
    // ── Page background (paper) ──────────────────────────────────────────────
    // Reduced to the window ∩ page box under a windowed paint (`cull::bg_rect`) so
    // the ONE page-spanning fill stays device-bounded at high zoom (offset alone
    // leaves it page-sized and still overflows Skia). `clip == None` → full page.
    p.set_fill_style_str(PAGE_BG);
    if let Some((bx, by, bw, bh)) = crate::cull::bg_rect(clip, page_w, page_h) {
        p.fill_rect(bx, by, bw, bh);
    }

    // ── The pictures of the header and the footer, below all else ─────────────
    page.heads.paint_pictures(p, &page.on_paper);

    // From here on the coordinates are those of the content, if it is scaled.
    let is_scaled = *scale != 1.0;
    let ((origin_x, origin_y), right) = if is_scaled { ((0.0, 0.0), page.on_paper.inside((page_w, 0.0)).0) } else { (*at, page_w) };
    let inside = clip.filter(|_| is_scaled).map(|win| {
        let ((x0, y0), (x1, y1)) = (page.on_paper.inside((win.x0, win.y0)), page.on_paper.inside((win.x1, win.y1)));
        Rect { x0, y0, x1, y1 }
    });
    let clip = inside.as_ref().or(clip);
    if is_scaled {
        p.save();
        p.translate(at.0, at.1)?;
        p.scale(*scale, *scale)?;
    }

    // ── Header gutters: A/B/C column letters + 1/2/3 row numbers ─────────────
    // The gutters live INSIDE the page content box as an ORIGIN SHIFT: the grid
    // content begins at (origin + gutter). `origin_x`/`origin_y` are where
    // the gutter bands start;
    // the grid below shifts right+down by the gutter widths. cellAt applies the
    // SAME shift via the shared `gutter_dims` so hit-testing stays aligned.
    let (row_gutter_w, col_gutter_h) = gutter_dims(page);
    let grid_origin_x = origin_x + row_gutter_w;
    let grid_origin_y = origin_y + col_gutter_h;
    if col_gutter_h > 0.0 {
        paint_gutters(p, page, origin_x, origin_y, row_gutter_w, col_gutter_h);
    }
    // From here on the grid paints at the gutter-shifted origin, the titles after the
    // page's own cells.
    let own_x = grid_origin_x + page.own_at.0;
    for (at, part) in page.parts() {
        let origin = (grid_origin_x + at.0, grid_origin_y + at.1);
        // What stands slanted can go on to the edge of the paper, or to the page's own cells.
        let far = if origin.0 < own_x { part.content_w } else { part.content_w.max(right - origin.0) };
        paint_part(p, part, origin, far, font_cache, charts, clip, search, selected)?;
    }
    if is_scaled {
        p.restore();
    }
    page.heads.paint_texts(p, &page.on_paper, charts.theme, font_cache)
}

/// Paint the own cells of a page, or a part of its titles, with the first cell at `origin`, and
/// what is drawn on them. `far` is as in [`paint_cells`], the others as in
/// [`paint_sheet_page_clipped`].
#[allow(clippy::too_many_arguments)]
fn paint_part(
    p: &dyn Painter,
    page: &SheetPage,
    (origin_x, origin_y): (f64, f64),
    far: f64,
    font_cache: &FontCache,
    charts: &ChartPaint,
    clip: Option<&Rect>,
    search: Option<&SearchHighlight>,
    selected: Option<&SelectedObject>,
) -> Result<(), JsValue> {
    // Cull by ROW BAND (not per-cell): keep WHOLE rows whose y-band
    // intersects the window, so `paint_cells`'s per-row spill/clip occupancy
    // stays exact (a half-row would mis-compute Excel overflow neighbours). The
    // x-extent is left intact within a kept row — matching `paint_grid_viewport`.
    let whole = Rect { x0: 0.0, y0: 0.0, x1: page.content_w, y1: page.content_h };
    let view = clip.map_or(whole, |win| Rect { y0: win.y0 - origin_y, y1: win.y1 - origin_y, ..whole });
    // A text can go on beside the last column.
    let beside = Rect { x1: far.max(page.texts_end), ..view };
    let cells = visible_cells(page, view.y0, view.y1);

    // ── Gridlines (§18.3.1.87) ───────────────────────────────────────────────
    // Drawn first, behind cell text. Only across the content extent (the used
    // range), so a sparse sheet shows its grid without flooding the whole page.
    if page.view.grid_lines {
        let edges = (origin_x, origin_y, origin_x + page.content_w, origin_y + page.content_h);
        let mut xs = page.col_rails.iter().map(|x| origin_x + x);
        let mut ys = page.row_rails.iter().map(|y| origin_y + y);
        paint_grid_lines(p, &mut xs, &mut ys, edges);
        paint_merged_ground(p, &cells, view, origin_x, origin_y);
    }

    // Fills (§18.8.20) over gridlines, borders (§18.8.4) over fills, then cell
    // text with §18 overflow semantics — shared with the grid-viewport path.
    // Search highlights are painted inside paint_cells (shared print + grid).
    paint_cells(p, page, origin_x, origin_y, &cells, beside, far, font_cache, search)?;

    // ── What is drawn on the sheet — Excel's drawing layer floats ABOVE the grid ─
    // Clipped to the page content rect: an object spanning a page break keeps
    // its full box on every page it intersects, so the clip shows exactly the
    // slice belonging to this page.
    let view = clip.map_or(whole, |win| Rect { x0: win.x0 - origin_x, x1: win.x1 - origin_x, ..view });
    let objects = in_view(&page.objects, &view, font_cache, search);
    if !objects.is_empty() {
        p.save();
        p.begin_path();
        p.rect(origin_x, origin_y, page.content_w, page.content_h);
        p.clip();
        paint_objects(p, &objects, (origin_x, origin_y), charts);
        p.restore();
    }
    if selected.is_some() {
        // One that goes on on the next page is open here. The line is half outside of what it
        // is around, which can end where the page's content does.
        let half = OUTLINE_WIDTH_PX / 2.0;
        p.save();
        p.begin_path();
        p.rect(origin_x - half, origin_y - half, page.content_w + 2.0 * half, page.content_h + 2.0 * half);
        p.clip();
        outline_selected(p, &page.objects, (origin_x, origin_y), selected);
        p.restore();
    }

    Ok(())
}

/// Paint `objects`, the lowest first, on a sheet whose content begins at `origin`. One
/// that fails is not whole, and the others are: a picture that cannot be drawn is no
/// reason to lose the page.
fn paint_objects(p: &dyn Painter, objects: &[Shown], origin: (f64, f64), charts: &ChartPaint) {
    for object in objects {
        let _ = object.paint(p, origin, charts);
    }
}

/// The most empty cells of a view that a gradient begins anew in. An area with more
/// of them has it once.
const MOST_GRADIENTS: usize = 4096;

/// Paint the cell layer of a sheet page — fills (§18.8.20) over the
/// gridlines, data bars (§18.3.1.28), icons and the signs of pivot tables over the
/// fills, then per-edge borders (§18.8.4), then per-cell styled
/// text with Excel overflow/clip semantics (§18 general alignment). Shared by
/// the paged [`paint_sheet_page`] and the virtualised [`paint_grid_viewport`];
/// the only per-caller difference is the content origin.
///
/// `origin_x`/`origin_y` is the grid content origin (gutter-shifted for the
/// paged path, scroll-shifted for the viewport). `cells` are the ones to paint;
/// `page` still supplies `content_w` (the spill clip extent) and the cells that
/// the sheet does not write. `view` is the part of the content that shows, and `far`
/// how far to the right of the origin a cell can go that stands slanted. Excel
/// paint order is fills → bars → borders → text, so a filled cell hides the grid
/// beneath it and a border overpaints the fill edge.
///
/// Before all of them, the gridlines go from under the text that runs over the
/// cells next to it, and so do the borders that it crosses ([`Edges::open`]), and the
/// gridlines go from inside the pivot tables. The fills of those cells and the other
/// borders are drawn after that, and the text over them.
#[allow(clippy::too_many_arguments)]
fn paint_cells(
    p: &dyn Painter,
    page: &SheetPage,
    origin_x: f64,
    origin_y: f64,
    cells: &[&PageCell],
    view: Rect,
    far: f64,
    font_cache: &FontCache,
    search: Option<&SearchHighlight>,
) -> Result<(), JsValue> {
    let texts = place_texts(page, origin_x, origin_y, cells, view, far, font_cache);
    let blanks = visible_blanks(page, view);
    let slanted_blanks = slant::blanks(page, view);
    let slanted = slant::slanted(page, view, cells, &slanted_blanks);
    let (mut edges, mut diagonals) = visible_edges(page, view, &blanks);
    let mut cleared = Vec::new();
    for text in &texts {
        let (Some(first), Some(last)) = (text.lines.first(), text.lines.last()) else { continue };
        let (cell, x, y) = (text.cell, origin_x + text.cell.x, origin_y + text.cell.y);
        // Declared: a turned text crosses no border.
        let (mut x0, mut x1) = text.clears;
        if text.turn.is_none() {
            let (from, to) = text.within(origin_x);
            (x0, x1) = (from.max(first.x), to.min(last.x + last.advance));
            edges.open((x0 - origin_x, x1 - origin_x), (cell.y, cell.y + cell.h));
        }
        // Nor are there gridlines in the cells that share a text (§18.18.40), beside it either.
        let shared = cell.text_w > cell.w;
        if shared {
            (x0, x1) = (x0.min(x), x1.max(x + cell.text_w));
        }
        if page.view.grid_lines && (shared || matches!(text.cut, Cut::Spill(..))) && x1 > x0 {
            p.set_fill_style_str(PAGE_BG);
            fill_box(p, (x0, y, x1 - x0, cell.h));
            cleared.push((x0, y, x1, y + cell.h));
            // The gridlines round the text stay.
            paint_grid_lines(p, &mut once(x).filter(|x| *x == x0), &mut once(y), (x0, y, x1, y + cell.h));
        }
    }

    if page.view.grid_lines {
        paint_pivot_ground(p, page, view, (origin_x, origin_y), &cleared);
    }

    if !slanted.is_empty() {
        // On paper, the headings of the rows are left of the cells.
        let reach = BORDER_REACH;
        p.save();
        p.begin_path();
        p.rect(origin_x - reach, origin_y + view.y0 - reach, far + reach, view.y1 - view.y0 + 2.0 * reach);
        p.clip();
    }
    if page.view.grid_lines {
        slanted.iter().for_each(|cells| cells.paint_ground(p, (origin_x, origin_y)));
    }

    // Nor does a gridline show between the dashes of a border or the lines of a double
    // one, as in the pictures of §18.18.3.
    let mut strokes = edges.strokes();
    strokes.extend(slanted.iter().flat_map(|cells| cells.edges(page).strokes()));
    for stroke in strokes.iter().filter(|stroke| page.view.grid_lines && stroke.is_open()) {
        p.set_fill_style_str(PAGE_BG);
        let ((x0, y0), (x1, y1)) = stroke.ends((origin_x, origin_y), 0.0);
        p.fill_on_pixels(x0, y0, x1, y1, 1.0, 1.0);
    }

    // ── Cell FILLS (§18.8.20) — paint OVER the gridlines ─────────────────────
    // Excel paint order: a filled cell hides the grid beneath it, so fills go
    // down after the gridlines and before the borders/text.
    let mut fills: Vec<(&CellFill, Xywh)> = Vec::new();
    let mut left = MOST_GRADIENTS;
    let (row0, row1) = visible_bands(&page.row_rails, view.y0, view.y1);
    let (col0, col1) = visible_bands(&page.col_rails, view.x0, view.x1);
    for (cols, rows, look) in &blanks {
        let Some(fill) = look.fill.as_deref().filter(|_| look.lean.is_none()) else { continue };
        let (cols, rows) = (cols.start.max(col0)..cols.end.min(col1), rows.start.max(row0)..rows.end.min(row1));
        let mut size = (cols.len(), rows.len());
        if matches!(fill, CellFill::Linear(..)) && size.0 * size.1 <= left {
            left -= size.0 * size.1;
            size = (1, 1);
        }
        for row in rows.step_by(size.1.max(1)) {
            for col in cols.clone().step_by(size.0.max(1)) {
                let (x, y) = (page.col_rails[col], page.row_rails[row]);
                let (w, h) = (page.col_rails[col + size.0] - x, page.row_rails[row + size.1] - y);
                if w > 0.0 && h > 0.0 {
                    fills.push((fill, (origin_x + x, origin_y + y, w, h)));
                }
            }
        }
    }
    for cell in cells {
        if let Some(fill) = cell.look.fill.as_deref().filter(|_| cell.look.lean.is_none()) {
            fills.push((fill, (origin_x + cell.x, origin_y + cell.y, cell.w, cell.h)));
        }
    }
    paint_fills(p, (origin_x, origin_y), fills);
    slanted.iter().for_each(|cells| cells.paint_fills(p, (origin_x, origin_y)));
    paint_bars(p, page, cells, view, (origin_x, origin_y));
    icons::paint_icons(p, cells, view, (origin_x, origin_y));
    Sparks::paint(p, page, view, (origin_x, origin_y))?;
    texts.iter().filter_map(|text| text.sign).for_each(|sign| sign.paint(p));

    // ── Cell BORDERS (§18.8.4) — paint OVER the fills ────────────────────────
    diagonals.extend(slanted.iter().flat_map(slant::Slanted::diagonals));
    for ((x, y, w, h), lean, borders) in diagonals.into_iter().filter(|((.., w, h), ..)| *w > 0.0 && *h > 0.0).take(MOST_DIAGONALS) {
        paint_diagonals(p, (origin_x + x, origin_y + y, w, h), lean, borders);
    }
    edges.paint(p, &strokes, (origin_x, origin_y));
    if !slanted.is_empty() {
        p.restore();
    }

    // ── Cell text (§18 general alignment) ────────────────────────────────────
    p.set_text_baseline("alphabetic");
    for text in &texts {
        // The styles whose font and whose colour the canvas has. The first is that of all pieces
        // of most texts.
        let first = text.lines.first().map_or(0, |line| line.style);
        let (font, color) = (Cell::new(first), Cell::new(first));
        p.set_font(&text.styles[first].font);
        p.set_fill_style_str(text.styles[first].color);
        let set_font = |style: usize| {
            if text.styles[font.replace(style)].font != text.styles[style].font {
                p.set_font(&text.styles[style].font);
            }
        };
        let set_color = |style: usize| {
            if text.styles[color.replace(style)].color != text.styles[style].color {
                p.set_fill_style_str(text.styles[style].color);
            }
        };
        // Only text that has no room in its cell is clipped: clipping fitting text
        // would expose the shaping-vs-canvas font measurement drift as chopped
        // glyph edges at the column rails; such drift appears whenever a cell
        // paints with a family other than the one it was shaped with.
        let turn = text.turn.unwrap_or(Mat::IDENTITY);
        let slanted = turn.a != 0.0 && turn.b != 0.0;
        let draw = || {
            turn.paint(p, || {
                for line in text.lines.iter().filter(|line| !line.text.is_empty()) {
                    set_font(line.style);
                    set_color(line.style);
                    p.fill_text(&line.text, line.x, line.baseline_y)?;
                }
                for &(x0, x1, y, style) in text.rules.iter().filter(|_| slanted) {
                    set_color(style);
                    p.fill_rect(x0, y - 0.5, x1 - x0, 1.0);
                }
                Ok(())
            })?;
            // The others are drawn with the canvas level again, as the pixels of one that is
            // turned are not known. It has the colour of before then.
            if text.turn.is_some() {
                color.set(first);
            }
            for &(x0, x1, y, style) in text.rules.iter().filter(|_| !slanted) {
                set_color(style);
                let ((x0, y0), (x1, y1)) = (turn.apply(x0, y), turn.apply(x1, y));
                if text.turn.is_none() {
                    p.fill_on_pixels(x0, y0 - 0.5, (x1 - 1.0).max(x0), y0 - 0.5, 1.0, 1.0);
                } else {
                    let (top, foot) = (y0.min(y1), y0.max(y1));
                    p.fill_on_pixels(x0 - 0.5, top, x0 - 0.5, (foot - 1.0).max(top), 1.0, 1.0);
                }
            }
            Ok::<_, JsValue>(())
        };
        if let Cut::No = text.cut {
            draw()?;
            continue;
        }
        let (x0, x1) = text.within(origin_x);
        p.save();
        p.begin_path();
        p.rect(x0, origin_y + text.cell.y, x1 - x0, text.cell.h);
        p.clip();
        let r = draw();
        p.restore();
        r?;
    }

    // ── Search highlights (full-text search) ─────────────────────────────────
    // Additive translucent swipe over every cell (in this culled slice) whose
    // text matches the query — painted LAST so it sits over the cell text like a
    // marker. Lives here, in the SHARED cell painter, so BOTH the print page and
    // the continuous grid viewport get it from their own visible `cells` slice +
    // origin. Read-only over the page model; matching reuses `find_matches`.
    if let Some(sh) = search {
        if !sh.needle.is_empty() {
            p.save();
            // CELL-LEVEL highlight (Excel-style): one translucent rect over the WHOLE
            // matching cell — NOT per-occurrence substrings. A single common char in a
            // 13k-char cell would otherwise run find_matches (Vec of ~1k ranges) AND shape the
            // text prefix to every match (O(len²)/cell) → a main-thread freeze. Here
            // it's an early-exit contains-check (`CellSearch`, no Vec, no shaping)
            // plus one fill_rect. The ACTIVE cell — identified by A1 ref, an identity
            // that survives the windowed slice + merge-covered suppression — paints
            // hotter (the SML analogue of the WML active swap).
            let mut found = super::CellSearch::new(sh.needle, sh.opts);
            for cell in cells {
                if cell.text.is_empty() || !found.finds(&cell.text) {
                    continue;
                }
                let (fill, alpha) = sh.color(sh.active_ref == Some(cell.ref_a1.as_str()));
                p.set_global_alpha(alpha);
                p.set_fill_style_str(fill);
                fill_box(p, (origin_x + cell.x, origin_y + cell.y, cell.w, cell.h));
            }
            p.restore();
        }
    }

    Ok(())
}

/// The bands between `rails` that are in a view from one place to another, and those just
/// outside, whose cells have a part in the edges at its rim.
fn bands_around(rails: &[f64], from: f64, to: f64) -> Range<usize> {
    let (first, last) = visible_bands(rails, from - BORDER_REACH, to + BORDER_REACH);
    first..last
}

/// The page's `blanks` in and around `view` that show.
pub(super) fn visible_blanks(page: &SheetPage, view: Rect) -> Vec<Alike> {
    let cols = bands_around(&page.col_rails, view.x0, view.x1);
    let rows = bands_around(&page.row_rails, view.y0, view.y1);
    let mut looks = Looks::new(&page.formats, &page.tables, &page.rules);
    let mut shown = Vec::new();
    for blank in &page.blanks {
        blank.stretches(page, cols.clone(), rows.clone(), &mut looks, &mut shown);
    }
    shown.retain(|(.., look)| look.has_ink());
    shown
}

/// How far the middle of a digit is above the line that it stands on, in parts of the size of its
/// font.
const DIGIT_MIDDLE: f64 = 0.375;

/// The text of a cell and where it is drawn (absolute page coordinates).
struct PlacedText<'a> {
    cell: &'a PageCell,
    /// Takes the lines and the rules to where they stand, if the text is turned ([`Bed`]).
    turn: Option<Mat>,
    /// One for each of the fonts of the text.
    styles: Vec<Style<'a>>,
    /// Those that show, from the first to the last. One where the cell neither wraps
    /// its text nor has its letters below each other. Or the parts of each from left to right:
    /// the [`fit::pieces`] of one, or those that are in one font.
    lines: Vec<PlacedLine>,
    /// The lines under and through the text ([`wrap::Ruler::rules`]), each from one x to
    /// another at a y, and its style: from the first character of a line to the last, or of
    /// its part in one font. Declared, not
    /// measured in Excel: also under the blanks between them that fill a cell
    /// (§18.8.31 `* `), but not under those at both ends of a number (`_x`).
    ///
    /// An accounting underline of a text is about as wide as its cell, as seen in Excel
    /// for Mac. Declared, not seen: it leaves the margin and the indent of the cell free,
    /// goes on under a text that runs over the cells beside it, is so under each line of
    /// one that wraps, and is as wide as `TRUE` or an error under those. One of a part of a text
    /// is as long as that: "underlining under each character" (§18.18.85). Excel for Mac was
    /// seen to draw none under one word.
    rules: Vec<(f64, f64, f64, usize)>,
    cut: Cut,
    /// From where to where a slanted text takes the gridlines away, for the height of its
    /// row: between the cells that it runs over, as seen in Excel for Mac. Nothing for others,
    /// and for one whose cell slants, which does that itself.
    clears: (f64, f64),
    /// The box before it, if it is the label of an item of a pivot table.
    sign: Option<PlacedSign>,
}

impl PlacedText<'_> {
    /// From where to where the text may be drawn.
    fn within(&self, origin_x: f64) -> (f64, f64) {
        match self.cut {
            Cut::Spill(from, to) => (from, to),
            _ => (origin_x + self.cell.x, origin_x + self.cell.x + self.cell.text_w),
        }
    }
}

/// How a part of a text is drawn.
struct Style<'a> {
    /// As the canvas takes it ([`fonts::css_font`]).
    font: String,
    color: &'a str,
    /// As [`wrap::Ruler::rules`] has them.
    drop: f64,
    rules: Vec<(f64, bool)>,
}

struct PlacedLine {
    /// All of it, or [`wrap::shown_part`], and empty where nothing fills it.
    text: String,
    /// The place of its [`Style`].
    style: usize,
    x: f64,
    advance: f64,
    baseline_y: f64,
}

/// Where a text that has no room in its cell ends.
enum Cut {
    /// It has room.
    No,
    /// At the edges of its cell: one that wraps, shrinks, stands upright or has its
    /// letters below each other never leaves it, and nor does what is no text ([`fit`]).
    AtCell,
    /// At the first and the last x that a line may take: over the EMPTY cells
    /// next to it (left-aligned text spills right, right-aligned left, centred
    /// both ways), up to the first one with a value ([`super::model::CellText::stops`]),
    /// or to the edge of the content. A slanted text goes on to that in any case.
    Spill(f64, f64),
}

/// Place the text of each of `cells` that has one and shows in `view`.
fn place_texts<'a>(
    page: &'a SheetPage,
    origin_x: f64,
    origin_y: f64,
    cells: &[&'a PageCell],
    view: Rect,
    far: f64,
    font_cache: &FontCache,
) -> Vec<PlacedText<'a>> {
    // One built face per (font, painted slice) instead of one (or two)
    // per cell measured.
    let faces = FaceCache::new();
    let mut rulers = Rulers::new(font_cache, &faces);

    // Per-row occupancy of the cells with a value (geometric: by the y of the row, for a
    // merged one by that of each row under it) — the spill/clip limits for every
    // cell in that row: where they begin and where they end, each in order.
    let mut rows: HashMap<u64, (Vec<f64>, Vec<f64>)> = HashMap::new();
    for cell in cells.iter().filter(|cell| cell.text.stops()) {
        let below = page.row_rails.partition_point(|&y| y <= cell.y);
        let under = page.row_rails[below..].iter().take_while(|&&y| y < cell.y + cell.h - 0.01);
        for y in once(&cell.y).chain(under) {
            let (starts, ends) = rows.entry(y.to_bits()).or_default();
            starts.push(cell.x);
            ends.push(cell.x + cell.w);
        }
    }
    for (starts, ends) in rows.values_mut() {
        starts.sort_by(f64::total_cmp);
        ends.sort_by(f64::total_cmp);
    }

    let step = LazyCell::new(|| page.formats.indent_px(font_cache, &faces));
    let mut left = FULL_TEXT;
    let mut parts_left = MOST_PARTS;
    let mut texts = Vec::new();
    for cell in cells {
        // A zero that is not shown (§18.3.1.87 `@showZeros`) keeps its cell all the
        // same, and so does a number with a bar or an icon alone: no text beside it runs over it.
        let hidden_zero = !page.view.zeros && cell.value == CellValue::Number(0.0);
        let hides = hidden_zero || cell.visual.as_ref().is_some_and(|visual| visual.hides_value);
        if cell.text.is_empty() || hides {
            continue;
        }
        let format = &*cell.look;
        let mut in_font = format.fonts(&cell.value);
        // Only text wraps, or runs over the cells beside it, not a number, a
        // truth value or an error.
        let is_text = matches!(cell.value, CellValue::Text(_));
        let wraps = format.wrap && is_text;
        // Whether each of its letters has a line. If not, it has a bed if it is turned.
        let stacked = format.turn == Some(Turn::Stacked);
        let turned = format.turn.filter(|_| !stacked);
        let slanted = turned.filter(|turn| !turn.is_quarter());
        // A quarter turned text shrinks until it is as long as its cell is high.
        let shrinks = format.shrinks && is_text && !wraps && !stacked && slanted.is_none();
        let fills = format.fills();
        let centered = format.horizontal == HorizontalAlignment::CenterContinuous && !format.shrinks && format.turn.is_none();
        // What an icon takes of the cell at its left. Declared, not measured in Excel: the text
        // has the rest, and is in the middle of that if it is centred.
        let icon = icons::place(cell);
        let taken = icon.map_or(0.0, |(x, _, size)| x + size - cell.x);
        let free = (origin_x + cell.x + taken, origin_y + cell.y, cell.w - taken, cell.h);
        // A sign moves the text on like an indent. A turned one stands beside it as beside an icon.
        let moved = cell.sign.map_or(0.0, Sign::room);
        let (taken, moved) = if format.turn.is_some() { (taken + moved, 0.0) } else { (taken, moved) };
        let (start, across) = (cell.x + taken, cell.text_w - taken);
        let stays = slanted.is_none() && (wraps || shrinks || fills || icon.is_some() || format.turn.is_some() || !is_text && !centered);
        let end = cell.x + cell.text_w;
        let (clip_x0, clip_x1) = if let Some(turn) = slanted {
            // No font has lines that are further apart than this.
            let largest = in_font.iter().map(|(_, font)| font.face.size_pt).fold(0.0, f64::max);
            let thick = 3.0 * pt_to_px(largest) * if wraps { wrap::most_lines(&cell.value.bar_text(), MOST_SLANTED) } else { 1 } as f64;
            let far = turn.shown(f64::INFINITY, cell.h + thick) + thick;
            (start - far, end + far)
        } else if stays {
            (start, end)
        } else {
            let (starts, ends) = &rows[&cell.y.to_bits()];
            let before = ends.partition_point(|&end| end <= cell.x + 0.01);
            let after = starts.partition_point(|&start| start < end - 0.01);
            (
                ends[..before].last().map_or(0.0, |end| end.max(0.0)),
                starts.get(after).map_or(page.texts_end, |start| start.min(page.texts_end)),
            )
        };
        if clip_x1 <= view.x0 || clip_x0 >= view.x1 {
            continue;
        }

        if in_font.len() > 1 {
            match parts_left.checked_sub(in_font.len()) {
                Some(left) => parts_left = left,
                None => in_font = vec![(usize::MAX, &format.font)],
            }
        }
        let mut ruler = rulers.of_text(&in_font);
        // Explicit alignment (§18.8.1) supersedes the value-kind general align.
        let own = cell.value.side();
        let leans = format.lean.is_some();
        let side = format.side(format.turn.map_or(own, |turn| turn.own_side(own, leans)));
        // From here on a turned text is a level one in its bed. That of a slanted text is as
        // large as the text, and has no end until that is known.
        let mut bed = Bed { origin: (origin_x, origin_y), x: cell.x, y: cell.y, w: cell.text_w, h: cell.h, view, turn: None };
        let (mut align, mut v_align) = (side, format.v_align);
        let (mut start, mut across, mut taken) = (start, across, taken);
        let on_page = (origin_x + start, origin_y + cell.y, across, cell.h);
        let bed_of = |turn: Turn, size| {
            let view = (origin_x + view.x0, origin_y + view.y0, view.x1 - view.x0, view.y1 - view.y0);
            turn.bed(size, on_page, (side, format.v_align), format.lean, view)
        };
        if let Some(turn) = turned {
            (align, v_align) = turn.sides(side, format.v_align);
            if slanted.is_none() {
                bed = bed_of(turn, (cell.h, across));
            }
            // Only a number is fitted to the height of a slanted cell.
            let room = if slanted.is_some() && is_text { f64::INFINITY } else { turn.room(cell.h) };
            (start, across, taken) = (0.0, room, 0.0);
        }
        let (clip_x0, clip_x1) = if turned.is_some() { (0.0, across) } else { (clip_x0, clip_x1) };
        // Where the text may stand, less the inset.
        let [before, after] = format.indents(align, || *step);
        let (from, mut width) = (start + before + moved, across - before - moved - after);
        let inside = width - 2.0 * CELL_TEXT_INSET_PX;
        let has_parts = format.num_fmt.as_ref().is_some_and(|f| f.has_parts);
        // A line whose parts have places of their own, if the format asks for that.
        let shown = if !is_text {
            // As wide as the cell, or what has room on both sides of its middle.
            let middle = start + across / 2.0;
            // Of a number that is stacked all shows.
            let width = if stacked { f64::INFINITY } else { 2.0 * (middle - clip_x0).min(clip_x1 - middle) };
            let (shown, size) = fit::shown(cell, width, before + after, format, &ruler);
            ruler.font_pt = size;
            Some(shown)
        } else if !wraps && in_font.len() == 1 && cell.value.bar_text().len() <= SHORT_TEXT && (fills || has_parts) {
            fit::whole(cell, format)
        } else {
            None
        };
        if shrinks {
            let text = shown.as_ref().map_or_else(|| cell.text.get(), |shown| shown.with_pads(|c| c));
            ruler.shrink(fit::shrunk(&text, wrap::room(width), &ruler));
        }
        let shown = if fills { shown.map(|shown| fit::filled(shown, inside, &mut left, &ruler)) } else { shown };
        let color = match &shown {
            Some(shown) => shown.color,
            None => format.num_fmt.as_ref().and_then(|f| f.text_color()),
        };
        let color = color.and_then(|place| page.formats.section_color(place));
        // A slanted text has no end that a filling could reach.
        let filled = if slanted.is_some() { 0.0 } else { inside };
        let of_cell = shown.is_none();
        let (mut pieces, whole) = match shown {
            Some(shown) if stacked => (None, shown.with_pads(|_| ' ').into_owned().into()),
            Some(shown) => (Some(fit::pieces(shown, filled, &mut left, &ruler)), "".into()),
            None => (None, cell.text.get()),
        };
        let (above, below) = ruler.line();

        let in_full = whole.len() <= SHORT_TEXT || whole.len() <= left;
        if in_full {
            left = left.saturating_sub(whole.len());
        }
        // Of a text that is not read in full, nobody knows how many lines there
        // are to spread.
        let spreads = matches!(v_align, VAlign::Spread | VAlign::SpreadMiddle);
        let v_align = if in_full || !spreads { v_align } else { VAlign::Top };
        // The highest and the lowest line that there can be.
        let line_h = above + below;
        let least_h = ruler.each().map(|ruler| ruler.line()).map(|(above, below)| above + below).fold(line_h, f64::min);
        let by_line = wraps || stacked;
        let in_columns = wraps && stacked;
        let ends = if stacked {
            Ends::Letter { columns: in_columns }
        } else if wraps {
            Ends::At(wrap::room(width))
        } else {
            Ends::Never
        };
        let (part, lines) = if let Some(pieces) = &pieces {
            (0..0, [Line { text: 0..0, advance: pieces.iter().map(|piece| piece.1).sum(), parts: Vec::new() }].into())
        } else if in_full {
            let kept = by_line && of_cell;
            let lines = if kept { page.formats.broken.of(&cell.text, ends, &ruler) } else { wrap::lines(&whole, ends, &ruler).into() };
            (0..whole.len(), lines)
        } else if let Some(turn) = slanted {
            // As much as one line shows of it, also if that is in some lines. Declared: so one
            // that is held at its end, in a row that has room for more than the window shows,
            // has earlier letters there than it would have in full.
            let reach = turn.shown(view.x1 - view.x0 + on_page.2 + line_h, cell.h + line_h);
            wrap::shown_part(&whole, HAlign::Left, ends, &ruler, &|lines| lines.len() > MOST_SLANTED || lines.iter().map(|line| line.advance).sum::<f64>() >= reach)
        } else if in_columns {
            // No column is narrower than its margin, and one more could begin beside the cell.
            let most = (across.min(view.x1 - start) / (2.0 * CELL_TEXT_INSET_PX)).max(0.0) + 1.0;
            wrap::shown_part(&whole, HAlign::Left, ends, &ruler, &|lines| lines.len() as f64 >= most * (bed.h / least_h + 1.0))
        } else if by_line {
            let held = match v_align {
                VAlign::Top | VAlign::Spread | VAlign::SpreadMiddle => HAlign::Left,
                VAlign::Middle => HAlign::Center,
                VAlign::Bottom => HAlign::Right,
            };
            // Two lines more, for the ones that are cut off at both ends.
            let reach = reach(held, bed.h, (bed.view.y0 - bed.y).max(0.0), (bed.view.y1 - bed.y).min(bed.h)) + 2.0 * line_h;
            wrap::shown_part(&whole, held, ends, &ruler, &|lines| lines.len() as f64 * least_h >= reach)
        } else if turned.is_some() {
            wrap::shown_part(&whole, HAlign::Left, ends, &ruler, &|lines| lines[0].advance > inside)
        } else {
            let reach = reach(align, width, clip_x0.max(bed.view.x0) - from, clip_x1.min(bed.view.x1) - from);
            wrap::shown_part(&whole, align, ends, &ruler, &|lines| lines[0].advance >= reach)
        };

        let (mut lines, mut cut, mut clears) = (&*lines, Cut::No, (0.0, 0.0));
        if slanted.is_some() {
            lines = &lines[..lines.len().min(MOST_SLANTED)];
        }
        // A text that is not read in full has more lines than are known, so they keep close
        // together.
        let spaced = in_full || slanted.is_some() || in_columns;
        let most_apart = if spaced { ruler.px_of(0..usize::MAX) } else { line_h };
        let own = ruler.after(part.start);
        let high = |line: &Line| {
            let (above, below) = own.line_of(line.text.clone());
            High { above, below, most_apart: if spaced { own.px_of(line.text.clone()) } else { above + below } }
        };
        let highs: Vec<_> = lines.iter().filter(|_| in_font.len() > 1).map(high).collect();
        if let Some(turn) = slanted {
            width = lines.iter().map(|line| line.advance).fold(0.0, f64::max) + 2.0 * CELL_TEXT_INSET_PX;
            let thick = match highs.split_last() {
                Some((last, others)) => others.iter().map(|high| high.most_apart).sum::<f64>() + last.above + last.below,
                None => (lines.len() - 1) as f64 * most_apart + line_h,
            };
            bed = bed_of(turn, (width, thick));
            let (_, y, _, h) = bed.around(width);
            // What comes after that is above or below the row.
            let (x, _, w, _) = bed.around(turn.room(cell.h));
            if x > origin_x + view.x1 || x + w < origin_x + view.x0 {
                continue;
            }
            let (cell_x, end) = (origin_x + cell.x, origin_x + if leans { far } else { page.texts_end });
            let within = |from: f64, to: f64, first: f64, last: f64| from > first - 0.01 && to < last + 0.01;
            let low = !within(y, y + h, on_page.1, on_page.1 + cell.h);
            if low || !within(x, x + w, cell_x, cell_x + cell.text_w) {
                cut = Cut::Spill(origin_x, end);
                // The gridline at the left of its own cell stays.
                let first = if x > cell_x - 0.01 { x.max(cell_x + 1.0) } else { x.max(origin_x) };
                clears = if leans { clears } else { (first, (x + w).min(end)) };
            }
            if low {
                align = HAlign::Left;
            }
        }

        // Lines that stand below each other have a place across the cell together. Declared: of
        // letters in several sizes a column has as many as if all were as high as the highest.
        let columns = if stacked {
            let most = if in_columns { (bed.h / most_apart).max(1.0) as usize } else { usize::MAX };
            let align = if in_columns && format.horizontal == HorizontalAlignment::General { HAlign::Left } else { align };
            turn::columns(&whole[part.clone()], lines, most, (start, across), align)
        } else {
            vec![(0..lines.len(), from, width)]
        };
        let align = if stacked { HAlign::Center } else { align };
        let (origin_x, origin_y) = bed.origin;
        let (box_x, box_y) = (origin_x + bed.x, origin_y + bed.y);
        let styles = in_font.iter().zip(ruler.each()).map(|(&(_, font), ruler)| {
            let (drop, rules) = ruler.rules(font);
            let css = fonts::css_font(font.italic, font.bold, ruler.font_pt, &rulers.of(font).0);
            Style { font: css, color: color.unwrap_or(&font.color), drop, rules }
        });
        let styles: Vec<_> = styles.collect();
        // Where the text begins that the box of a sign is before, and the middle of its digits.
        let mut begins = (on_page.0 + CELL_TEXT_INSET_PX, on_page.1 + on_page.3 / 2.0);
        let mut placed: Vec<PlacedLine> = Vec::new();
        let mut rules = Vec::new();
        for (column, from, width) in columns {
            let (lines, highs) = (&lines[column.clone()], highs.get(column).unwrap_or(&[]));
            let (top, pitch) = stack_lines(bed.h, line_h, most_apart, lines.len().max(1), v_align);
            let tops = stack_uneven(bed.h, highs, v_align);
            // Where a line begins, and how far it goes above its baseline and below it.
            let stands = |n: usize| match highs {
                [] => (top + n as f64 * pitch, (above, below)),
                highs => (tops[n], (highs[n].above, highs[n].below)),
            };
            let (top, last) = (stands(0).0, stands(lines.len().saturating_sub(1)));
            let foot = last.0 + (last.1.0 + last.1.1);
            if (by_line || turned.is_some()) && (top < -0.01 || foot > bed.h + 0.01) {
                cut = Cut::AtCell;
            }
            let (left, inside) = (origin_x + from + CELL_TEXT_INSET_PX, width - 2.0 * CELL_TEXT_INSET_PX);
            let start_of = |line: &Line| {
                let x = match align {
                    HAlign::Left => left,
                    // Seen in Excel for Mac: the beginning shows.
                    _ if turned.is_some() && line.advance > inside + 0.01 => left,
                    HAlign::Right => origin_x + from + width - CELL_TEXT_INSET_PX - line.advance,
                    HAlign::Center => origin_x + from + (width - line.advance) / 2.0,
                };
                // A number can need the margin of its cell.
                let moves = stays && !by_line && !shrinks && (turned.is_none() || !is_text);
                if moves { x.min(box_x + bed.w - 1.0 - line.advance).max(box_x + taken + 1.0) } else { x }
            };
            if let Some(line) = lines.first().filter(|_| format.turn.is_none()) {
                let (top, (above, _)) = stands(0);
                begins = (start_of(line), box_y + top + above - DIGIT_MIDDLE * pt_to_px(ruler.font_pt));
            }
            for (n, line) in lines.iter().enumerate() {
                let (top, (above, below)) = stands(n);
                let line_h = above + below;
                let shows = |from: f64, to: f64| top < to && top + line_h > from;
                let empty = line.text.is_empty();
                if by_line && (empty || !shows(0.0, bed.h) || !shows(bed.view.y0 - bed.y, bed.view.y1 - bed.y)) {
                    continue;
                }
                let x = start_of(line);
                if x < box_x - 0.01 || x + line.advance > box_x + bed.w + 0.01 {
                    cut = if stays { Cut::AtCell } else { Cut::Spill(origin_x + clip_x0, origin_x + clip_x1) };
                }
                let baseline_y = box_y + top + above;
                let text = &whole[part.clone()];
                let first = placed.len();
                let mut x = x;
                let mut add = |text: Option<String>, advance: f64, style: usize| {
                    placed.extend(text.map(|text| PlacedLine { text, style, x, advance, baseline_y: baseline_y + styles[style].drop }));
                    x += advance;
                };
                if let Some(pieces) = pieces.take() {
                    pieces.into_iter().for_each(|(text, advance)| add(text.map(|text| wrap::drawn(&text)), advance, 0));
                } else if line.parts.is_empty() {
                    add(Some(wrap::drawn(&text[line.text.clone()])), line.advance, own.place(line.text.start));
                } else {
                    line.parts.iter().for_each(|part| add(Some(part.drawn(text)), part.advance, own.place(part.text.start)));
                }
                for alike in placed[first..].chunk_by(|one, next| one.style == next.style) {
                    let (first, last) = (&alike[0], &alike[alike.len() - 1]);
                    let (x0, x1) = (first.x, last.x + last.advance);
                    rules.extend(styles[first.style].rules.iter().filter(|_| x1 > x0).map(|&(under, accounting)| {
                        let of_cell = accounting && is_text && styles.len() == 1;
                        let (x0, x1) = if of_cell { (x0.min(left), x1.max(left + inside)) } else { (x0, x1) };
                        (x0, x1, baseline_y + under, first.style)
                    }));
                }
            }
        }
        let sign = cell.sign.and_then(|sign| PlacedSign::new(sign, begins, free));
        texts.push(PlacedText { cell, turn: bed.turn, styles, lines: placed, rules, cut, clears, sign });
    }
    texts
}

/// Where the first of `count` lines, each `line` high, begins below the top of a
/// cell of height `h`, and how far it is from one to the next (§18.8.1
/// `@vertical`).
///
/// Declared, not measured in Excel: the lines touch the edge of the cell. They are
/// `most_apart`, as far as rows of one line are, or less where the cell has not so
/// much room, but no less than the font asks. So the lines of a text fill the row
/// that is as high as they need. Of lines that are higher than their cell the first
/// ones show at the top, the last ones at the foot, by the alignment. But a single
/// one stands in the middle whatever the format says.
pub(super) fn stack_lines(h: f64, line: f64, most_apart: f64, count: usize, align: VAlign) -> (f64, f64) {
    let steps = (count - 1) as f64;
    let pitch = if count > 1 { ((h - line) / steps).min(most_apart).max(line) } else { line };
    let room = h - line - steps * pitch;
    match align {
        _ if count == 1 && room <= 0.0 => (room / 2.0, line),
        VAlign::SpreadMiddle if count == 1 => (room / 2.0, pitch),
        VAlign::Spread | VAlign::SpreadMiddle if room > 0.0 && count > 1 => (0.0, pitch + room / steps),
        VAlign::Top | VAlign::Spread | VAlign::SpreadMiddle => (0.0, pitch),
        VAlign::Middle => (room / 2.0, pitch),
        VAlign::Bottom => (room, pitch),
    }
}

/// A line of a text whose lines are not alike.
struct High {
    /// How far it goes above its baseline and below it.
    above: f64,
    below: f64,
    /// From its top to that of the next one.
    most_apart: f64,
}

/// Where each of the lines `highs` of a text begins in a cell `h` pixels high. They stand as those
/// of [`stack_lines`] do, close together or so far apart that they fill the row that they need.
/// The room between them is shared alike.
fn stack_uneven(h: f64, highs: &[High], align: VAlign) -> Vec<f64> {
    let heights: Vec<f64> = highs.iter().map(|high| high.above + high.below).collect();
    let Some((&last, others)) = heights.split_last() else { return Vec::new() };
    let apart = highs.iter().zip(others).map(|(high, line)| high.most_apart - line).sum::<f64>() / others.len().max(1) as f64;
    // As if all were as high as the last one, in a cell that is as much lower.
    let more: f64 = others.iter().map(|line| line - last).sum();
    let (first, pitch) = stack_lines(h - more, last, last + apart, heights.len(), align);
    let tops = heights.iter().scan(first, |top, line| Some(std::mem::replace(top, *top + line + pitch - last)));
    tops.collect()
}

/// Paint the two Excel-gray header gutter bands plus their labels.
///
/// `gx`/`gy` is the gutter (margin) origin — the top-left of the LEFT row-number
/// band and the TOP column-letter band. The grid content sits at
/// `(gx + row_gutter_w, gy + col_gutter_h)`. Column letters (`col_letters(
/// first_col + k)`) are centered over each col-rail span; row numbers
/// (`page.row_numbers[i]`) are right-aligned in the left band over each row band. Those of
/// the page's titles come before them.
/// The TOP-LEFT corner (the gutter intersection) is filled but unlabeled, like
/// Excel's select-all box.
fn paint_gutters(
    p: &dyn Painter,
    page: &SheetPage,
    gx: f64,
    gy: f64,
    row_gutter_w: f64,
    col_gutter_h: f64,
) {
    let grid_x = gx + row_gutter_w;
    let grid_y = gy + col_gutter_h;
    let (content_w, content_h) = page.size();
    // The parts at the top have the columns, and those at the left the rows.
    let across = || page.parts().filter(|(at, _)| at.1 == 0.0).map(|(at, part)| (grid_x + at.0, part));
    let down = || page.parts().filter(|(at, _)| at.0 == 0.0).map(|(at, part)| (grid_y + at.1, part));

    // ── Gutter band fills ────────────────────────────────────────────────────
    p.set_fill_style_str(GUTTER_FILL);
    // Top band (column letters): spans the corner + the grid content width.
    fill_box(p, (gx, gy, row_gutter_w + content_w, col_gutter_h));
    // Left band (row numbers): below the corner, down the grid content height.
    fill_box(p, (gx, grid_y, row_gutter_w, content_h));

    // ── Gutter separators, along the bottom of the top band and the right of the
    // left one ───────────────────────────────────────────────────────────────
    let edges = (gx, gy, grid_x + content_w, grid_y + content_h);
    paint_grid_lines(p, &mut once(grid_x), &mut once(grid_y), edges);

    // ── Hidden-range markers (the Excel heavier boundary rule) ──────────────
    // One heavier stroke in the header gutter at each hidden col/row range
    // boundary. Geometry-driven (zero-size rail spans) — hidden-less pages
    // emit NOTHING here, keeping the paint stream byte-identical.
    let marks = |from: f64, rails: &[f64]| hidden_boundary_marks(rails).into_iter().map(move |rail| from + rail);
    let col_marks: Vec<f64> = across().flat_map(|(x, part)| marks(x, &part.col_rails)).collect();
    let row_marks: Vec<f64> = down().flat_map(|(y, part)| marks(y, &part.row_rails)).collect();
    if !col_marks.is_empty() || !row_marks.is_empty() {
        p.set_fill_style_str(HIDDEN_MARKER_COLOR);
        for x in col_marks {
            p.fill_on_pixels(x, gy, x, gy + col_gutter_h, HIDDEN_MARKER_WIDTH_PX, 1.0);
        }
        for y in row_marks {
            p.fill_on_pixels(gx, y, gx + row_gutter_w, y, HIDDEN_MARKER_WIDTH_PX, 1.0);
        }
    }

    // ── Labels ───────────────────────────────────────────────────────────────
    p.set_fill_style_str(GUTTER_TEXT_COLOR);
    p.set_font(&format!(
        "{GUTTER_FONT_PX}px -apple-system, BlinkMacSystemFont, \"Segoe UI\", sans-serif"
    ));
    p.set_text_baseline("middle");

    // Column letters: centered over each rail span (rails are page-local, so add
    // the grid origin). `col_rails` has n+1 entries; n spans → n letters.
    p.set_text_align("center");
    let letter_y = gy + col_gutter_h / 2.0;
    for (grid_x, page, k) in across().flat_map(|(x, part)| (0..part.col_rails.len().saturating_sub(1)).map(move |k| (x, part, k))) {
        let x0 = grid_x + page.col_rails[k];
        let x1 = grid_x + page.col_rails[k + 1];
        // A HIDDEN column's span is zero-width — its letter skips (like Excel).
        if x1 <= x0 {
            continue;
        }
        let cx = (x0 + x1) / 2.0;
        let label = col_letters(page.first_col + k as u32);
        let _ = p.fill_text(&label, cx, letter_y);
    }

    // Row numbers: right-aligned in the left band, vertically centered in each
    // row band (parallel to the gaps between row_rails).
    p.set_text_align("right");
    let label_x = grid_x - 2.0;
    for (grid_y, page, i, rn) in down().flat_map(|(y, part)| part.row_numbers.iter().enumerate().map(move |(i, rn)| (y, part, i, rn))) {
        if i + 1 >= page.row_rails.len() {
            continue;
        }
        let y0 = grid_y + page.row_rails[i];
        let y1 = grid_y + page.row_rails[i + 1];
        // A HIDDEN row's band is zero-height — its number skips (like Excel).
        if y1 <= y0 {
            continue;
        }
        let cy = (y0 + y1) / 2.0;
        let _ = p.fill_text(&rn.to_string(), label_x, cy);
    }

    // Restore defaults the cell-text walk relies on (left align, alphabetic).
    p.set_text_align("left");
    p.set_text_baseline("alphabetic");
}

/// How far beside its place a border is drawn (§18.18.3), in pixels.
pub(super) const BORDER_REACH: f64 = 2.0;

/// The borders of the cells that show in `view`, of `blanks` and those that the sheet
/// writes, those of merged regions as a whole, and the cells and regions with diagonals.
/// The lines of tables are among them. Declared: not those of a merged region, as Excel
/// merges no cells in a table. Of a cell that stands slanted only the foot is there.
fn visible_edges<'a>(page: &'a SheetPage, view: Rect, blanks: &'a [Alike]) -> (Edges<'a>, Vec<Diagonals<'a>>) {
    let rails = |rails: &'a [f64], bands: Range<usize>| &rails[bands.start..(bands.end + 1).min(rails.len())];
    let (xs, ys) = (&page.col_rails[..], &page.row_rails[..]);
    let (cols, rows) = (rails(xs, bands_around(xs, view.x0, view.x1)), rails(ys, bands_around(ys, view.y0, view.y1)));
    let (mut edges, mut diagonals) = (CellEdges::new(cols, rows), Vec::new());
    let ([x0, .., x1], [y0, .., y1]) = (cols, rows) else { return (edges.settled(), diagonals) };
    let area = Rect { x0: *x0, y0: *y0, x1: *x1, y1: *y1 };
    for (cols, rows, look) in blanks {
        let (xs, ys) = (&xs[cols.start..=cols.end], &ys[rows.start..=rows.end]);
        let (x, y, w, h) = (xs[0], ys[0], xs[cols.len()] - xs[0], ys[rows.len()] - ys[0]);
        for (borders, edges) in [(&look.borders, &mut edges.own), (&look.table_lines, &mut edges.of_tables)] {
            let Some(borders) = borders else { continue };
            let [left, right, top, bottom, ..] = &**borders;
            let upright = look.lean.is_none();
            let [left, right, top] = [left, right, top].map(|edge| if upright { edge } else { &None });
            // One line along all columns of a row, and one along all rows of a column.
            for row in ys.windows(2) {
                edges.add_box((x, row[0], w, row[1] - row[0]), [&None, &None, top, bottom]);
                if upright && has_diagonals(borders) {
                    diagonals.extend(xs.windows(2).map(|col| ((col[0], row[0], col[1] - col[0], row[1] - row[0]), 0.0, &**borders)));
                }
            }
            for col in xs.windows(2) {
                edges.add_box((col[0], y, col[1] - col[0], h), [left, right, &None, &None]);
            }
        }
    }
    for cell in visible_cells(page, area.y0, area.y1) {
        let (x, y, w, h) = (cell.x, cell.y, cell.w, cell.h);
        if x >= area.x1 || x + w <= area.x0 {
            continue;
        }
        let upright = cell.look.lean.is_none();
        edges.add((x, y, w, h), &cell.look, cell.merged.as_deref(), [upright, upright, upright, true]);
        let borders = cell.look.borders.as_deref().filter(|borders| upright && has_diagonals(borders));
        diagonals.extend(borders.map(|borders| ((x, y, w, h), 0.0, borders)));
    }
    (edges.settled(), diagonals)
}

/// The box of a cell or a region with diagonals, how far beside its foot its upper line is, and
/// its borders.
pub(super) type Diagonals<'a> = (Xywh, f64, &'a CellBorders);

/// How many cells of a view show their diagonals.
const MOST_DIAGONALS: usize = 10_000;

/// Paint the diagonals of a cell or a merged region (§18.8.4) from corner to corner.
/// Declared: on a page a region has them in the part that lies there.
fn paint_diagonals(p: &dyn Painter, (x, y, w, h): Xywh, lean: f64, [.., up, down]: &CellBorders) {
    for (edge, a, b) in [(up, (x, y + h), (x + w + lean, y)), (down, (x + lean, y), (x + w, y + h))] {
        let Some(edge) = edge else { continue };
        let (a, b) = edge.dash.as_ref().map_or((a, b), |dash| dashed_part(a, b, dash));
        stroke_styled(p, edge, EdgeSide::Top, a, b);
    }
}

/// Fill a box of a sheet in the fill colour, on whole device pixels: one that
/// ends where another begins leaves nothing between them.
pub(super) fn fill_box(p: &dyn Painter, (x, y, w, h): Xywh) {
    p.fill_on_pixels(x, y, x + w, y + h, 0.0, 0.0);
}

/// Frame a box from `(x0, y0)` to `(x1, y1)` in the fill colour, with lines a pixel wide that
/// lie in it.
pub(super) fn frame_box(p: &dyn Painter, (x0, y0, x1, y1): (f64, f64, f64, f64)) {
    // A line lies after its place.
    let (right, foot) = ((x1 - 1.0).max(x0), (y1 - 1.0).max(y0));
    for x in [x0, right] {
        p.fill_on_pixels(x, y0, x, foot, 1.0, 1.0);
    }
    for y in [y0, foot] {
        p.fill_on_pixels(x0, y, right, y, 1.0, 1.0);
    }
}

/// Gridlines at `xs` and at `ys`, from one edge of the box `(x0, y0, x1, y1)` to
/// the other.
pub(super) fn paint_grid_lines(
    p: &dyn Painter,
    xs: &mut dyn Iterator<Item = f64>,
    ys: &mut dyn Iterator<Item = f64>,
    (x0, y0, x1, y1): (f64, f64, f64, f64),
) {
    p.set_fill_style_str(GRIDLINE_COLOR);
    for x in xs {
        p.fill_on_pixels(x, y0, x, y1, 1.0, 1.0);
    }
    for y in ys {
        p.fill_on_pixels(x0, y, x1, y, 1.0, 1.0);
    }
}

/// No gridline is inside a pivot table in the compact or the outline form, as in Excel for Mac
/// and in the pictures of §18.18.77. Those at its left and its top stay, but for where one of
/// `texts` runs over them, whose boxes are given by two corners each. Declared: a pivot table
/// without a style is no other in that (not seen in Excel).
fn paint_pivot_ground(p: &dyn Painter, page: &SheetPage, view: Rect, (ox, oy): (f64, f64), texts: &[(f64, f64, f64, f64)]) {
    // What shows of the bands from number `from` to `to`, where the first of all has number
    // `first`: its two ends, and whether the first of them is at its start.
    let shown = |rails: &[f64], bands: (usize, usize), first: u32, (from, to): (u32, u32)| {
        let place = |number: u32| (number.saturating_sub(first) as usize).clamp(bands.0, bands.1);
        let (start, end) = (place(from), place(to + 1));
        (start < end).then(|| (rails[start], rails[end], first + start as u32 == from))
    };
    let Some(&first_row) = page.row_numbers.first() else { return };
    let (cols, rows) = (visible_bands(&page.col_rails, view.x0, view.x1), visible_bands(&page.row_rails, view.y0, view.y1));
    for MergeRegion { min_row, min_col, max_row, max_col } in page.tables.without_gridlines() {
        let Some((x0, x1, has_left)) = shown(&page.col_rails, cols, page.first_col, (min_col, max_col)) else { continue };
        let Some((y0, y1, has_top)) = shown(&page.row_rails, rows, first_row, (min_row, max_row)) else { continue };
        let (x0, y0, x1, y1) = (ox + x0, oy + y0, ox + x1, oy + y1);
        p.set_fill_style_str(PAGE_BG);
        fill_box(p, (x0, y0, x1 - x0, y1 - y0));
        paint_grid_lines(p, &mut once(x0).filter(|_| has_left), &mut empty(), (x0, y0, x1, y1));
        p.set_fill_style_str(PAGE_BG);
        for (_, top, _, foot) in texts.iter().filter(|text| has_left && text.0 < x0 && x0 < text.2 && y0 <= text.1 && text.1 < y1) {
            p.fill_on_pixels(x0, *top, x0, *foot, 1.0, 0.0);
        }
        paint_grid_lines(p, &mut empty(), &mut once(y0).filter(|_| has_top), (x0, y0, x1, y1));
    }
}

/// A merged region is one cell (§18.3.1.55): the gridlines go from inside it. The
/// ones at its right and its foot are those of the cells after it.
fn paint_merged_ground(p: &dyn Painter, cells: &[&PageCell], view: Rect, origin_x: f64, origin_y: f64) {
    for m in cells.iter().filter(|m| m.merged.is_some() && m.is_within(view)) {
        let (x, y) = (origin_x + m.x, origin_y + m.y);
        p.set_fill_style_str(PAGE_BG);
        fill_box(p, (x, y, m.w, m.h));
        paint_grid_lines(p, &mut once(x), &mut once(y), (x, y, x + m.w, y + m.h));
    }
}

/// How many bytes of text the cells of one paint draw in full, whether it shows
/// or is cut off at the next cell. A page of a workbook has a few thousand, but
/// a file can put the longest text there is (32,767 characters) into thousands
/// of cells. After this many, a cell draws only
/// [`wrap::shown_part`] of a long text.
pub(crate) const FULL_TEXT: usize = 256 * 1024;

/// How many parts in fonts of their own the texts of one paint have. Declared: a text for which
/// there are not enough left is in the font of its cell. It takes 1,000 cells with nine each.
const MOST_PARTS: usize = 8192;

/// How far a text goes that shows from `from` to `to`, both in a cell of `size`
/// that holds it with `align`, counted from where it is held.
fn reach(align: HAlign, size: f64, from: f64, to: f64) -> f64 {
    match align {
        HAlign::Left => to,
        HAlign::Right => size - from,
        HAlign::Center => 2.0 * (size / 2.0 - from).max(to - size / 2.0),
    }
}

// ─── Continuous grid view (virtual scroller) ─────────────────────────────────
// Paints ONE viewport window of an unbounded continuous SheetPage (see
// grid::continuous_page): the TS grid adapter owns a native scroll container whose
// spacer spans the full sheet extent (real draggable scrollbar), and calls this
// on every scroll frame with the current offsets. Only the visible row band's
// cells are painted (grid::visible_cells — binary-searched), so cost per frame
// is O(visible), not O(sheet). Gutters are painted LAST at viewport-fixed
// positions (sticky headers). Cell-loop logic mirrors paint_sheet_page over the
// visible slice — deliberate duplication over refactoring the proven paged
// path.

/// Excel-style freeze boundary line — darker than the gridline gray so the
/// pinned bands read as pinned (§18.3.1.66 frozen panes, grid view).
const FREEZE_LINE_COLOR: &str = "#8a8a8a";

/// The grid's row numbers and column letters.
const GRID_HEADING_COLOR: &str = "#444444";

/// Frozen-pane paint context (§18.3.1.66, grid view only). `bands` is the
/// shared quadrant mapping ([`super::pane::PaneBands`] — the SAME helper the
/// hit-test consumes); `band_page` is the windowed page over the pinned rows
/// (rows `1..=ySplit`, view-clipped), present iff rows are frozen — the corner
/// and top-band quadrants read their cells from it while the left band and the
/// body read the scrolled window page.
pub(crate) struct PaneCtx<'a> {
    pub(crate) bands: super::pane::PaneBands,
    pub(crate) band_page: Option<&'a SheetPage>,
}

/// Paint the `[scroll_x, scroll_y, +view_w, +view_h]` window of a continuous
/// sheet page onto a viewport-sized canvas.
///
/// `gutters` is the sticky `(row_gutter_w, col_gutter_h)` — passed explicitly
/// (Grid v2) because the page is now a WINDOW: deriving the row-gutter width
/// from the window's own `row_numbers` (the old `gutter_dims(page)`) would
/// make the gutter widen as you scroll down a tall sheet; the renderer derives
/// it once from the sheet's effective max row, matching `grid_extent`.
///
/// `pane` (frozen panes): the grid paints as up to FOUR quadrants — the pinned
/// corner, the pinned top row band, the pinned left column band, and the
/// scrolling body — each the SAME region paint under its own clip with the
/// frozen axis' scroll zeroed ([`super::pane::axis_segments`], the shared
/// quadrant mapping). `None` (every pane-less sheet) collapses to ONE segment
/// per axis whose values are the exact pane-less expressions — the paint
/// stream is byte-identical (pinned by `pane_tests`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_grid_viewport(
    p: &dyn Painter,
    page: &SheetPage,
    gutters: (f64, f64),
    scroll_x: f64,
    scroll_y: f64,
    view_w: f64,
    view_h: f64,
    normal_font: &SheetFont,
    font_cache: &FontCache,
    _bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    selected_object: Option<&SelectedObject>,
    search: Option<&SearchHighlight>,
    cell_sel: Option<&super::select::CellSelPaint>,
    pane: Option<&PaneCtx>,
) -> Result<(), JsValue> {
    let (gut_w, gut_h) = gutters;
    let (band_w, band_h) = pane.map_or((0.0, 0.0), |pc| (pc.bands.band_w, pc.bands.band_h));
    // The pinned-axis view segments (ONE per axis when pane-less — the exact
    // pane-less window math; band + body when frozen).
    let segs_x = super::pane::axis_segments(gut_w, view_w, band_w, scroll_x);
    let segs_y = super::pane::axis_segments(gut_h, view_h, band_h, scroll_y);

    p.set_fill_style_str(PAGE_BG);
    p.fill_rect(0.0, 0.0, view_w, view_h);

    // ── Content quadrants (each clipped beyond the sticky gutters) ──────────
    // Pinned-row quadrants (corner + top band) read the band page; the left
    // band + body read the scrolled window page.
    for sy in &segs_y {
        let qpage = if sy.pinned {
            pane.and_then(|pc| pc.band_page).unwrap_or(page)
        } else {
            page
        };
        for sx in &segs_x {
            paint_grid_region(
                p, qpage, sx, sy, gut_w, gut_h, font_cache, charts,
                selected_object, search, cell_sel,
            )?;
        }
    }

    if gut_h > 0.0 {
        paint_sticky_gutters(p, page, gutters, (view_w, view_h), (&segs_x, &segs_y), normal_font, font_cache, cell_sel, pane);
    }

    // ── Freeze boundary lines (§18.3.1.66) — the Excel-style darker rule at
    // the freeze edge, drawn LAST so it crosses the header gutters like Excel's.
    // Pane-gated: a pane-less paint never reaches here (byte-identity).
    if pane.is_some() {
        p.set_fill_style_str(FREEZE_LINE_COLOR);
        if band_w > 0.0 {
            p.fill_on_pixels(gut_w + band_w, 0.0, gut_w + band_w, view_h, 1.0, 1.0);
        }
        if band_h > 0.0 {
            p.fill_on_pixels(0.0, gut_h + band_h, view_w, gut_h + band_h, 1.0, 1.0);
        }
    }

    Ok(())
}

/// Paint the sticky bands of a grid, which do not scroll: the column letters above
/// it and the row numbers beside it (§18.3.1.87 `@showRowColHeaders`).
#[allow(clippy::too_many_arguments)]
fn paint_sticky_gutters(
    p: &dyn Painter,
    page: &SheetPage,
    (gut_w, gut_h): (f64, f64),
    (view_w, view_h): (f64, f64),
    (segs_x, segs_y): (&[super::pane::AxisSeg], &[super::pane::AxisSeg]),
    normal_font: &SheetFont,
    font_cache: &FontCache,
    cell_sel: Option<&super::select::CellSelPaint>,
    pane: Option<&PaneCtx>,
) {
    // Top band: column letters at the visible rail spans.
    p.set_fill_style_str(GUTTER_FILL);
    fill_box(p, (0.0, 0.0, view_w, gut_h));
    // Left band: row numbers for the visible bands.
    fill_box(p, (0.0, 0.0, gut_w, view_h));
    paint_grid_lines(p, &mut once(gut_w), &mut once(gut_h), (0.0, 0.0, view_w, view_h));

    let label_family = fonts::resolve_font_with_fallbacks(&normal_font.family, font_cache);
    p.set_font(&format!("10px {label_family}"));
    p.set_fill_style_str(GRID_HEADING_COLOR);
    p.set_text_baseline("middle");

    // Column letters (clip to the area right of the corner box), one pass per
    // x segment so frozen-column letters stay pinned with their cells.
    for sx in segs_x {
        let ox = gut_w - sx.scroll;
        p.save();
        p.begin_path();
        p.rect(sx.view0, 0.0, sx.len, gut_h);
        p.clip();
        p.set_text_align("center");
        // Hidden-range marker dedupe (consecutive hidden cols share one rail).
        let mut last_mark: Option<u64> = None;
        for k in 0..page.col_rails.len().saturating_sub(1) {
            let x0 = page.col_rails[k];
            let x1 = page.col_rails[k + 1];
            if x1 < sx.content0 || x0 > sx.content1 {
                continue;
            }
            // A HIDDEN column's span is zero-width: its letter SKIPS and the
            // Excel heavier boundary rule marks the gutter instead. Hidden-
            // gated — visible spans never collapse, so hidden-less sheets
            // paint byte-identically.
            if x1 <= x0 {
                if last_mark != Some(x0.to_bits()) {
                    last_mark = Some(x0.to_bits());
                    let x = ox + x0;
                    p.set_fill_style_str(HIDDEN_MARKER_COLOR);
                    p.fill_on_pixels(x, 0.0, x, gut_h, HIDDEN_MARKER_WIDTH_PX, 1.0);
                    p.set_fill_style_str(GRID_HEADING_COLOR);
                }
                continue;
            }
            let label = super::grid::col_letters(page.first_col + k as u32);
            let _ = p.fill_text(&label, ox + (x0 + x1) / 2.0, gut_h / 2.0);
        }
        p.restore();
    }

    // Row numbers (clip to below the corner box), one pass per y segment (the
    // pinned segment labels the band page's frozen rows).
    for sy in segs_y {
        let qpage = if sy.pinned {
            pane.and_then(|pc| pc.band_page).unwrap_or(page)
        } else {
            page
        };
        let oy = gut_h - sy.scroll;
        let (band0, band1) = visible_bands(&qpage.row_rails, sy.content0, sy.content1);
        p.save();
        p.begin_path();
        p.rect(0.0, sy.view0, gut_w, sy.len);
        p.clip();
        p.set_text_align("right");
        // Hidden-range marker dedupe (consecutive hidden rows share one rail).
        let mut last_mark: Option<u64> = None;
        for b in band0..band1 {
            let y0 = qpage.row_rails[b];
            let y1 = qpage.row_rails[b + 1];
            // A HIDDEN row's band is zero-height: its number SKIPS and the
            // Excel heavier boundary rule marks the gutter instead.
            if y1 <= y0 {
                if last_mark != Some(y0.to_bits()) {
                    last_mark = Some(y0.to_bits());
                    let y = oy + y0;
                    p.set_fill_style_str(HIDDEN_MARKER_COLOR);
                    p.fill_on_pixels(0.0, y, gut_w, y, HIDDEN_MARKER_WIDTH_PX, 1.0);
                    p.set_fill_style_str(GRID_HEADING_COLOR);
                }
                continue;
            }
            let _ = p.fill_text(
                &qpage.row_numbers[b].to_string(),
                gut_w - 4.0,
                oy + (y0 + y1) / 2.0,
            );
        }
        p.restore();
    }
    p.set_text_align("left");

    // ── Selected header tint (cell selection) — a stronger swipe over the
    // selection's column span (top gutter) + row span (left gutter), clipped to
    // each band so it never bleeds into the corner or the content. Byte-identical
    // when no selection is set. Per pane segment, so a selection spanning the
    // freeze boundary highlights the header in every segment it crosses.
    if let Some(cs) = cell_sel {
        p.save();
        p.set_global_alpha(SEL_HEADER_ALPHA);
        p.set_fill_style_str(SEL_TINT);
        // Column header band.
        for sx in segs_x {
            p.save();
            p.begin_path();
            p.rect(sx.view0, 0.0, sx.len, gut_h);
            p.clip();
            fill_box(p, (gut_w - sx.scroll + cs.x0, 0.0, cs.x1 - cs.x0, gut_h));
            p.restore();
        }
        // Row header band.
        for sy in segs_y {
            p.save();
            p.begin_path();
            p.rect(0.0, sy.view0, gut_w, sy.len);
            p.clip();
            fill_box(p, (0.0, gut_h - sy.scroll + cs.y0, gut_w, cs.y1 - cs.y0));
            p.restore();
        }
        p.restore();
    }
}

/// Paint ONE grid quadrant: the content window `[sx.content0, sx.content1] ×
/// [sy.content0, sy.content1]` of `page`, clipped to the segment rects, with
/// the segments' effective scrolls (gridlines → merges → cells → filter buttons → drawings →
/// cell selection — the exact pane-less content pass, extracted verbatim so a
/// single-segment call is byte-identical to the pre-pane painter).
#[allow(clippy::too_many_arguments)]
fn paint_grid_region(
    p: &dyn Painter,
    page: &SheetPage,
    sx: &super::pane::AxisSeg,
    sy: &super::pane::AxisSeg,
    gut_w: f64,
    gut_h: f64,
    font_cache: &FontCache,
    charts: &ChartPaint,
    selected_object: Option<&SelectedObject>,
    search: Option<&SearchHighlight>,
    cell_sel: Option<&super::select::CellSelPaint>,
) -> Result<(), JsValue> {
    // Content origin in viewport coordinates (per the segment's eff. scroll).
    let ox = gut_w - sx.scroll;
    let oy = gut_h - sy.scroll;
    // Visible content window in content-local coordinates.
    let win_y0 = sy.content0;
    let win_y1 = sy.content1;
    let win_x0 = sx.content0;
    let win_x1 = sx.content1;

    p.save();
    p.begin_path();
    p.rect(sx.view0, sy.view0, sx.len, sy.len);
    p.clip();

    let (band0, band1) = visible_bands(&page.row_rails, win_y0, win_y1);
    let cells = visible_cells(page, win_y0, win_y1);
    let view = Rect { x0: win_x0, y0: win_y0, x1: win_x1, y1: win_y1 };

    if page.view.grid_lines && page.row_rails.len() >= 2 {
        let edges = (
            (ox + page.col_rails.first().copied().unwrap_or(0.0)).max(sx.view0),
            (oy + page.row_rails[band0]).max(sy.view0),
            (ox + page.col_rails.last().copied().unwrap_or(page.content_w)).min(sx.view1),
            (oy + page.row_rails[band1]).min(sy.view1),
        );
        let mut xs = page.col_rails.iter().filter(|x| (win_x0 - 1.0..=win_x1 + 1.0).contains(*x)).map(|x| ox + x);
        let mut ys = page.row_rails[band0..=band1].iter().map(|y| oy + y);
        paint_grid_lines(p, &mut xs, &mut ys, edges);
        paint_merged_ground(p, &cells, view, ox, oy);
    }

    // Fills (§18.8.20), borders (§18.8.4), then overflow-aware cell text —
    // shared with the paged path. Full rows are present in the visible slice,
    // so per-row occupancy (spill/clip) is exact.
    paint_cells(p, page, ox, oy, &cells, view, page.content_w, font_cache, search)?;
    Filters::paint(p, page, &cells, view, (ox, oy));
    Notes::paint(p, page, view, (ox, oy));

    // ── What is drawn on the sheet, ABOVE the cells and inside the content
    // clip (so it scrolls with the grid and never covers the sticky gutters).
    // One that straddles the freeze boundary paints per quadrant, clipped.
    let objects = in_view(&page.objects, &view, font_cache, search);
    paint_objects(p, &objects, (ox, oy), charts);
    // Per-quadrant clipped like everything above.
    outline_selected(p, &page.objects, (ox, oy), selected_object);

    // ── Cell selection — additive, inside the content clip.
    // Fires ONLY when a selection is set, so a no-selection render is byte-
    // identical (the SML equivalence pins hold). Painted per quadrant: a range
    // spanning the freeze boundary tints in every quadrant it intersects.
    if let Some(cs) = cell_sel {
        paint_cell_selection(p, cs, ox, oy);
    }
    p.restore(); // content clip

    Ok(())
}

/// Paint what a `view` of a chart sheet shows, which begins at its first two numbers and
/// is as large as the others: the sheet's page inside its margins, `page` large, and the
/// ground around it.
///
/// Declared: the ground is grey as in Excel, but not its grey, which is not measured. It
/// is the same with a dark theme, as the grid is.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_chart_sheet(
    p: &dyn Painter,
    objects: &[PageObject],
    page: (f64, f64),
    (left, top, view_w, view_h): Xywh,
    font_cache: &FontCache,
    charts: &ChartPaint,
    selected_object: Option<&SelectedObject>,
    search: Option<&SearchHighlight>,
) {
    p.set_fill_style_str(CHART_SHEET_GROUND);
    p.fill_rect(0.0, 0.0, view_w, view_h);
    let view = Rect { x0: left.max(0.0), y0: top.max(0.0), x1: page.0.min(left + view_w), y1: page.1.min(top + view_h) };
    if view.x0 >= view.x1 || view.y0 >= view.y1 {
        return;
    }
    let origin = (-left, -top);
    let shown = in_view(objects, &view, font_cache, search);
    p.save();
    p.begin_path();
    p.rect(view.x0 - left, view.y0 - top, view.x1 - view.x0, view.y1 - view.y0);
    p.clip();
    p.set_fill_style_str(PAGE_BG);
    p.fill_rect(view.x0 - left, view.y0 - top, view.x1 - view.x0, view.y1 - view.y0);
    paint_objects(p, &shown, origin, charts);
    p.restore();
    // The chart is as large as the page, and so the line around it is half outside.
    outline_selected(p, objects, origin, selected_object);
}

const CHART_SHEET_GROUND: &str = "#d0d0d0";

/// Outline the one of `objects` that is selected, on a sheet whose content begins at
/// `origin`. Without one nothing is painted, so the render is byte-identical.
fn outline_selected(p: &dyn Painter, objects: &[PageObject], origin: (f64, f64), selected: Option<&SelectedObject>) {
    let object = selected.and_then(|selected| named(objects, &selected.key, selected.index));
    if let Some(PageObject { frame: (x, y, w, h), turn, .. }) = object {
        outline(p, (origin.0 + x, origin.1 + y, *w, *h), *turn);
    }
}

/// Excel-green selection accent (cell selection). The range fill is translucent
/// so cell text shows through; the active cell is left UN-tinted (Excel white
/// active cell) via a range-minus-active band fill, then both get a border (thin
/// range, thick active).
const SEL_TINT: &str = "#217346";
const SEL_TINT_ALPHA: f64 = 0.15;
const SEL_HEADER_ALPHA: f64 = 0.30;

/// Paint the cell-selection accent in content space (`ox`/`oy` = content origin).
fn paint_cell_selection(p: &dyn Painter, cs: &super::select::CellSelPaint, ox: f64, oy: f64) {
    let (rx, ry) = (ox + cs.x0, oy + cs.y0);
    let (rw, rh) = (cs.x1 - cs.x0, cs.y1 - cs.y0);
    let (ax, ay) = (ox + cs.ax0, oy + cs.ay0);
    let (aw, ah) = (cs.ax1 - cs.ax0, cs.ay1 - cs.ay0);

    p.save();
    // Range tint MINUS the active cell (four bands), so the active cell reads
    // white/distinct inside the range (a collapsed single-cell selection yields
    // zero bands — just the borders below).
    p.set_global_alpha(SEL_TINT_ALPHA);
    p.set_fill_style_str(SEL_TINT);
    if ay > ry {
        fill_box(p, (rx, ry, rw, ay - ry)); // above the active cell
    }
    let ab = ay + ah;
    if ab < ry + rh {
        fill_box(p, (rx, ab, rw, (ry + rh) - ab)); // below
    }
    if ax > rx {
        fill_box(p, (rx, ay, ax - rx, ah)); // left, level with the active cell
    }
    let ar = ax + aw;
    if ar < rx + rw {
        fill_box(p, (ar, ay, (rx + rw) - ar, ah)); // right
    }
    p.set_global_alpha(1.0);

    // Range border (thin), and that of the active cell (thick, to tell it apart).
    for (cells, width_px) in [((rx, ry, rw, rh), 1.0), ((ax, ay, aw, ah), 2.0)] {
        let side = Some(Edge { width_px, color: SEL_TINT.to_string(), dash: None, ..Default::default() });
        let (x, y, w, h) = cells;
        let mut edges = Edges::new(&[x, x + w], &[y, y + h]);
        edges.add_box(cells, [&side; 4]);
        edges.paint(p, &edges.strokes(), (0.0, 0.0));
    }
    p.restore();
}
