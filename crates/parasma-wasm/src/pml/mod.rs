//! PowerPoint (PresentationML) renderer.
//!
//! Slide = print page sized
//! from `p:sldSz`, positioned shapes (own `a:xfrm`, else inherited layout
//! placeholder geometry, else the MASTER placeholder geometry, else a
//! `sldSz`-derived default box), and text rendering (txBody paragraphs/runs
//! through `engine::fonts` + `PaintCtx`, sizes/bold/italic/colour from `rPr`,
//! rPr-less runs through the lstStyle→txStyles chain, fonts via the latin
//! typeface). Shape fills are painted behind the text. Transitions are
//! deferred.
//!
//! Spec grounding (ECMA-376 Part 1):
//!  - §19  PresentationML — the slide envelope (`p:presentation`, `p:sld`,
//!    `p:sldSz`). A slide IS a print page.
//!  - §19.2.1.39  `p:sldSz cx/cy` — the slide size in EMU (default 9144000 ×
//!    6858000 = 4:3 screen). EMU → px via `engine::units::emu_to_px`.
//!  - §19.3.1.x  placeholder inheritance — a slide placeholder with no `a:xfrm`
//!    inherits position/size from the matching layout placeholder,
//!    else the MASTER placeholder (matched by `ph@type`/`@idx`,
//!    §19.7.10); rPr-less run text inherits size/bold/font/
//!    bullet/indent through the lstStyle → layout lstStyle → master
//!    `txStyles` chain (§19.3.1.52).
//!  - §20/§21  DrawingML — slide CONTENT (shapes `p:sp`, text bodies `p:txBody`,
//!    runs `a:r`); painted via `engine::fonts` + `PaintCtx`.
//!
//! [`deck`] reads the presentation, its slides and what they are made from, and [`tree`]
//! what each of them draws. [`shape`] lays a slide out as a [`SlidePage`], and the renderer
//! here paints that. Pages stream into the Viewer's SHARED `pml_pages`
//! (borrowed shared state, same discipline as SML — the renderer holds
//! NO back-reference to `Viewer`).

#![cfg_attr(not(test), allow(dead_code))]

mod deck;
mod inherit;
pub(crate) mod links;
pub(crate) mod select;
pub(crate) mod shape;
pub(crate) mod table;
mod tree;

#[cfg(test)]
pub(crate) mod tests;

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashSet;

use wasm_bindgen::JsValue;

use crate::engine::effect;
use crate::engine::fonts::FontCache;
use crate::engine::geom::trace_path;
use crate::engine::images::{ImageBytes, PartBytes};
use crate::engine::paint::Painter;
use crate::engine::shape::{set_shape_fill_style, stroke_dashed, ShapeFill, ShapePaint, AT_SHAPE};
use crate::engine::text_body::{
    self, count_paragraph_matches, paint_paragraph_stack, stack_height, BodyHighlight, VAnchor, WrapMode,
};
use crate::engine::units::emu_to_px;

use shape::SlidePage;

/// Default slide size in EMU when `p:sldSz` is absent: 9144000 × 6858000, the
/// 4:3 `screen4x3` size (§19.2.1.39).
const DEFAULT_SLD_CX_EMU: i64 = 9_144_000;
const DEFAULT_SLD_CY_EMU: i64 = 6_858_000;

/// The relationship from the presentation to a slide, and from a slide to another one that a
/// link on it leads to (§13.3.6, §13.3.8).
const REL_SLIDE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";

/// The PowerPoint renderer's document-specific state: what the deck has, until a layout
/// makes pages of it.
pub(crate) struct PmlRenderer {
    slides: Vec<deck::Slide>,
    /// The size of a slide, EMU (§19.2.1.39), and in CSS px.
    size: (i64, i64),
    page_w: f64,
    page_h: f64,
    /// The files of the pictures by their keys ([`shape::image_key`]).
    images: Vec<(String, ImageBytes)>,
    /// The parts of the charts by their keys ([`shape::chart_key`]).
    chart_xml: Vec<(String, PartBytes)>,
    /// The table styles that the presentation has (§21.1.3.11).
    table_styles: table::TableStyles,
}

impl PmlRenderer {
    /// Reads a `.pptx`. One in the Strict class of the standard is read as the
    /// Transitional one that [`strict`](crate::repair::strict) makes of it.
    pub(crate) fn from_pptx(bytes: Vec<u8>) -> Result<Self, JsValue> {
        let bytes = crate::repair::strict::downgrade_strict_package(&bytes).unwrap_or(bytes);
        let deck::Deck { size, slides, images, charts, table_styles, unread } =
            deck::Deck::read(&bytes).ok_or_else(|| JsValue::from_str("pptx parse failed: no presentation in it can be read"))?;
        if let Some(first) = unread.first() {
            let (blank, all) = (unread.len(), slides.len());
            crate::console_warn(&format!("pptx: {blank} of {all} slides cannot be read and are blank, the first of them slide {}", first + 1));
        }
        Ok(PmlRenderer { slides, size, page_w: emu_to_px(size.0), page_h: emu_to_px(size.1), images, chart_xml: charts, table_styles })
    }

    /// The picture media bytes collected at load, keyed by slide-namespaced image
    /// key. The Viewer drains these into its shared `images` map (then JS decodes
    /// them to `ImageBitmap`s). Returns owned pairs (the renderer keeps none).
    pub(crate) fn take_images(&mut self) -> Vec<(String, ImageBytes)> {
        std::mem::take(&mut self.images)
    }

    /// The raw chart part XML collected at load, keyed by slide-namespaced chart
    /// key (`chart::pml::{slideIdx}::{relId}`). The Viewer drains these into its
    /// shared `chart_xml` map so `render_page_clipped` can feed the bytes to the shared
    /// `crate::chart::render_chart`. Returns owned pairs (the renderer keeps none).
    pub(crate) fn take_charts(&mut self) -> Vec<(String, PartBytes)> {
        std::mem::take(&mut self.chart_xml)
    }

    /// Page width/height in CSS px (uniform across slides; the slide size
    /// is presentation-wide). The Viewer mirrors this into its shared
    /// `page_size` so `pageSize()` returns the slide geometry.
    pub(crate) fn page_box(&self) -> (f64, f64) {
        (self.page_w, self.page_h)
    }

    /// Number of slides (§19.3.1.x). Drives the page count.
    pub(crate) fn slide_count(&self) -> usize {
        self.slides.len()
    }

    /// Build all slide pages synchronously (test-only — the production path
    /// streams them through `run_layout` with abort/yield). Lets native tests pin
    /// the resolved geometry + text without a wasm event loop.
    #[cfg(test)]
    pub(crate) fn build_pages_for_test(&self, font_cache: &FontCache) -> Vec<SlidePage> {
        self.slides.iter().map(|slide| shape::build_slide_page(slide, self.size, &self.table_styles, font_cache)).collect()
    }

    /// The fonts that the deck asks for, by the names that it has for them: those of its
    /// texts ([`shape::faces`]) and the two for Latin text of each theme. JS loads them,
    /// or fonts that stand in for them, before the layout.
    pub(crate) fn font_families(&self) -> Vec<String> {
        let mut set: HashSet<String> = HashSet::new();
        for slide in &self.slides {
            let theme = [&slide.theme.fonts.major_latin, &slide.theme.fonts.minor_latin];
            set.extend(theme.into_iter().flatten().filter(|face| !face.is_empty()).cloned());
            shape::faces(slide, &mut |face| {
                set.insert(face);
            });
        }
        set.into_iter().collect()
    }

    /// Stream one page per slide into the Viewer's SHARED `pml_pages`, firing
    /// `on_page` per page and honoring `layout_gen` for abort. Mirrors the SML
    /// streaming contract exactly (clear, build, push, fire, yield, re-check
    /// gen). Each page is built here (shape boxes resolved + text shaped) with
    /// the loaded `font_cache`.
    pub(crate) async fn run_layout(
        &self,
        pml_pages: &RefCell<Vec<SlidePage>>,
        layout_gen: &Cell<u64>,
        font_cache: &FontCache,
        mut on_page: impl FnMut(u32) -> Result<(), JsValue>,
    ) -> Result<u32, JsValue> {
        let my_gen = layout_gen.get();
        pml_pages.borrow_mut().clear();

        let mut count: u32 = 0;
        for slide in &self.slides {
            // Abort if a new document started loading (gen bumped). Never hold a
            // borrow across the await below; only read the Cell here.
            if layout_gen.get() != my_gen {
                break;
            }
            let page = shape::build_slide_page(slide, self.size, &self.table_styles, font_cache);
            let idx = {
                let mut p = pml_pages.borrow_mut();
                p.push(page);
                p.len() as u32 - 1
            };
            on_page(idx)?;
            count = idx + 1;
            crate::yield_to_browser().await;
            if layout_gen.get() != my_gen {
                break;
            }
        }
        Ok(count)
    }

    /// The theme of `slide` as a chart scheme lookup (`chart::with_scheme`),
    /// text and background names through its colour mapping.
    pub(crate) fn chart_scheme(&self, slide: usize) -> impl Fn(&str) -> Option<String> + '_ {
        let theme = self.slides.get(slide).map(|slide| &*slide.theme);
        move |name| {
            let v = name.parse::<ooxml_dml::types::STSchemeColorVal>().ok()?;
            text_body::resolve_scheme_color(&v, theme?)
        }
    }

    /// Paint slide page `idx`: its background, then its shapes in their order.
    /// `clip == None` is the whole slide. With a window each positioned item
    /// (picture / shape / table cell / chart) is culled by the upright box it
    /// covers, turned or not, ∩ `win` (`crate::cull::keep`), so the item walk is
    /// O(visible). The slide background fill is O(1) chrome → unconditional. A
    /// connector's stroke and arrowheads reach past its box, so connectors paint
    /// UNCONDITIONALLY for v1 (a path-bbox cull is a follow-on).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_page_clipped(
        &self,
        idx: usize,
        pml_pages: &RefCell<Vec<SlidePage>>,
        font_cache: &FontCache,
        chart_xml: &RefCell<std::collections::HashMap<String, PartBytes>>,
        p: &dyn Painter,
        clip: Option<&crate::cull::Rect>,
        search: Option<&BodyHighlight>,
        selection: Option<&select::PmlSelection>,
        selected_object: Option<&(usize, String)>,
    ) -> Result<(), JsValue> {
        let pages = pml_pages.borrow();
        let page = pages
            .get(idx)
            .ok_or_else(|| JsValue::from_str("page index out of range"))?;

        // The whole slide paints through the injected `p: &dyn Painter` (canvas
        // backend for live render, recording backend for the off-thread display
        // list) — mirroring `paint_wml_page`. The painter owns image resolution
        // (`draw_image` looks up its bitmap cache) and the pattFill tile cache; the
        // gradient/pattern/dash helpers END in the matching `p.set_*` trait method
        // (canvas builds the real gradient/pattern/dash; recorder emits an opcode).

        // The background spans the slide. Under a windowed paint only the window of it is
        // filled (`cull::bg_rect`), so that its extent on the device stays bounded by
        // the SLICE at high zoom (offset alone leaves it slide-sized and still overflows
        // Skia). A gradient keeps the axis of the whole slide.
        let fill_window = || {
            if let Some((x, y, w, h)) = crate::cull::bg_rect(clip, page.width, page.height) {
                p.fill_rect(x, y, w, h);
            }
        };
        let is_opaque = matches!(&page.bg, Some(ShapeFill::Solid(css)) if css.starts_with('#'));
        if !is_opaque {
            p.set_fill_style_str("#ffffff");
            fill_window();
        }
        match &page.bg {
            None => {}
            Some(ShapeFill::Picture(_)) => {
                ShapePaint { fill: page.bg.clone(), ..Default::default() }.paint_fill(p, (0.0, 0.0, page.width, page.height));
            }
            Some(fill) => {
                set_shape_fill_style(p, fill, 0.0, 0.0, page.width, page.height);
                fill_window();
            }
        }
        p.set_text_baseline("alphabetic");

        // Pictures first (behind the placeholder shapes, §19.3.1.37 `p:pic`),
        // cropped, faded, outlined and turned by their style, and culled by the
        // upright box they cover once turned. The painter resolves the
        // slide-namespaced image key: a decoded `ImageBitmap` draws at the
        // picture's box, a miss draws the shared grey placeholder (the canvas
        // backend does the lookup; the recorder records the key + the
        // main-thread replay resolves it).
        for pic in &page.pictures {
            let (x, y, w, h) = pic.transform().bounds(pic.frame());
            if !crate::cull::keep(clip, x, y, x + w, y + h) {
                continue;
            }
            let _ = crate::engine::images::draw_picture(p, &pic.image_key, pic.frame(), pic.style.as_deref());
        }
        p.set_text_baseline("alphabetic");

        // Running slide-global search-match counter, advanced in `search_pml_slide`
        // order (all shapes' paragraphs, then all table cells') so the active-match
        // emphasis can recover each match's global index. Advanced even for CULLED
        // shapes/cells (via `count_paragraph_matches`) so the index never drifts.
        let mut matched_so_far: usize = 0;
        for sh in &page.shapes {
            // Windowed cull: skip a shape whose box (and its text, which is inset
            // INSIDE the box) misses the window, each as it lies once turned. The
            // culled shape's matches still advance the global counter (cull-blind
            // numbering in search_pml_slide).
            let meets_window = [sh.transform, sh.text_transform].iter().any(|turn| {
                let (x, y, w, h) = turn.bounds(sh.frame());
                crate::cull::keep(clip, x, y, x + w, y + h)
            });
            if !meets_window {
                matched_so_far += count_paragraph_matches(&sh.paragraphs, search);
                continue;
            }
            // The geometry, its fill and its outline turn with the shape
            // (`a:xfrm`, §20.1.7.6): drawn upright under the shape's turn,
            // the outline over the fill and both under the text.
            sh.transform.paint(p, || {
                let filled = sh.paint.paint_fill(p, sh.frame());
                sh.paint.paint_outline(p, sh.frame(), filled);
                Ok(())
            })?;

            // The inset text box (bodyPr@lIns/tIns/rIns/bIns): wrapping fills
            // `text_w`, the text origin sits inside the insets, and the vertical
            // anchor offsets the WRAP-AWARE block (bodyPr@anchor). The
            // formula is the shared `shape_text_box` so paint + the text
            // selection reads use identical geometry. It is laid out upright
            // in the frame and drawn under the text's own turn.
            //
            // Deviation, declared: text turned by `bodyPr@rot`, or held upright
            // in a turned shape, is laid out across the unturned frame, not
            // re-wrapped to the box it then stands in; not measured.
            let (text_x, text_y, text_w) = shape_text_box(sh, font_cache);
            matched_so_far += sh.text_transform.paint(p, || {
                paint_paragraph_stack(p, &sh.paragraphs, text_x, text_y, text_w, sh.wrap, font_cache, search, matched_so_far)
            })?;
        }

        // Connectors (§19.3.1.19 `p:cxnSp`) paint after the shapes: stroke
        // the connector path (with its dash), then fill the head/tail
        // arrowhead triangles with the SAME line colour. Each is shape-local px
        // at the connector box, so save/translate like a shape, under the
        // box's turn.
        //
        // A connector IS its line, so the line and its arrowheads all cast its
        // shadow (§20.1.8.45). Declared: canvas casts one per draw where
        // §20.1.8.26 shadows the connector composited, so the shadow darkens
        // slightly where an arrowhead overlaps the line's end.
        for cn in &page.connectors {
            let _ = cn.transform.paint(p, (cn.x, cn.y, cn.w, cn.h), || {
                p.save();
                let _ = p.translate(cn.x, cn.y);
                let _ = effect::cast(p, cn.shadow.as_ref(), || {
                    p.begin_path();
                    trace_path(p, &cn.path, AT_SHAPE);
                    p.set_stroke_style_str(&cn.outline.color);
                    p.set_line_width(cn.outline.width_px);
                    stroke_dashed(p, &cn.outline, || p.stroke());
                    // Arrowheads: filled triangles in the line colour.
                    p.set_fill_style_str(&cn.outline.color);
                    for head in [&cn.head_arrow, &cn.tail_arrow].into_iter().flatten() {
                        p.begin_path();
                        trace_path(p, head, AT_SHAPE);
                        p.fill();
                    }
                    Ok(())
                });
                p.restore();
                Ok(())
            });
        }

        // Tables paint after the placeholder shapes (the z-order floor). Each cell:
        // solid fill → 4 solid borders → inset text (DML/Excel paint order).
        for tbl in &page.tables {
            for cell in &tbl.cells {
                // Windowed cull per cell (a table is a grid of independently-boxed
                // cells; the text is inset inside the cell box). A culled cell's
                // matches still advance the global counter (cull-blind numbering).
                if !crate::cull::keep(clip, cell.x, cell.y, cell.x + cell.w, cell.y + cell.h) {
                    matched_so_far += count_paragraph_matches(&cell.paragraphs, search);
                    continue;
                }
                if let Some(fill) = &cell.fill_hex {
                    p.set_fill_style_str(fill);
                    p.fill_rect(cell.x, cell.y, cell.w, cell.h);
                }
                // Four edge borders, each a solid stroke along the cell edge.
                paint_cell_edges(p, cell);

                // Cell text: PowerPoint always wraps cell text to the inset
                // text-box width (`text_w`), anchored vertically within the cell
                // (top/centre/bottom). The formula is the shared
                // `cell_text_box` so paint + the selection reads agree.
                let (cell_x, top, cell_w) = cell_text_box(cell, font_cache);
                matched_so_far += paint_paragraph_stack(
                    p,
                    &cell.paragraphs,
                    cell_x,
                    top,
                    cell_w,
                    WrapMode::Square,
                    font_cache,
                    search,
                    matched_so_far,
                )?;
            }
        }

        // Charts paint with the tables (after the placeholder shapes — the
        // z-order floor). The raw chart part XML is the standard DML
        // `c:chartSpace` (§21.2), so the SHARED `crate::chart::render_chart`
        // renders it AS-IS at the graphicFrame box. A chart whose bytes are
        // missing / unparseable / has empty series draws nothing (render_chart
        // returns false — honest, no placeholder box).
        {
            let charts = chart_xml.borrow();
            for ch in &page.charts {
                let (x, y, w, h) = ch.transform.bounds(ch.frame());
                if !crate::cull::keep(clip, x, y, x + w, y + h) {
                    continue;
                }
                if let Some(bytes) = charts.get(&ch.chart_key) {
                    let _ = ch.transform.paint(p, || {
                        crate::chart::with_scheme(self.chart_scheme(idx), || {
                            crate::chart::render_chart(bytes, p, ch.x, ch.y, ch.w, ch.h)
                        });
                        Ok(())
                    });
                }
            }
        }

        // Selection overlay — the ADDITIVE selection passes, painted LAST so they
        // read over the glyphs (translucent fill) / around the picture (outline).
        // Each fires only when a selection/object is set for THIS slide, so a
        // no-selection render emits zero extra draws and stays byte-identical.
        select::paint_selection_pass(p, page, idx, selection, font_cache);
        select::paint_object_outline_pass(p, page, idx, selected_object);
        Ok(())
    }
}

// ─── Shared text-box geometry ────────────────────────────────────────────────
//
// The inset text-box origin/width for a shape or table cell. BOTH the paint
// (`render_page_clipped`) AND the selection reads (`pml::select`) call these, and
// walk the lines in them with `engine::text_body::walk_paragraph_stack`, so their
// geometry can never drift.

/// The inset text box `(text_x, text_y, text_w)` for a shape's paragraph stack:
/// the insets inside the text rectangle of its outline (§20.1.9.22), plus the
/// vertical anchor offset (§21.1.2.1.1). Paint and selection share it.
///
/// Text that is held by its middle or its foot and is too tall for the
/// rectangle runs over the top of it. Deviation, declared: only as far up as
/// the inset from the top of the frame, where Excel was seen to let the text of
/// a rectangle run on.
pub(crate) fn shape_text_box(sh: &shape::SlideShape, font_cache: &FontCache) -> (f64, f64, f64) {
    let text_x = sh.x + sh.insets.left;
    let text_w = (sh.w - sh.insets.left - sh.insets.right).max(0.0);
    let avail_h = sh.h - sh.insets.top - sh.insets.bottom;
    let highest = -sh.paint.text.for_text(&sh.transform, &sh.text_transform, false).top;
    let band_top = sh.y + sh.insets.top;
    let text_y = match sh.anchor {
        VAnchor::Top => band_top,
        VAnchor::Center => {
            let block_h = stack_height(&sh.paragraphs, text_w, sh.wrap, font_cache);
            band_top + ((avail_h - block_h) / 2.0).max(highest)
        }
        VAnchor::Bottom => {
            let block_h = stack_height(&sh.paragraphs, text_w, sh.wrap, font_cache);
            band_top + (avail_h - block_h).max(highest)
        }
    };
    (text_x, text_y, text_w)
}

/// The inset text box `(text_x, text_y, text_w)` for a table cell's paragraph
/// stack — the cell inset origin plus the vertical anchor offset (§21.1.3.17).
/// Extracted verbatim from `render_page_clipped`'s per-cell block. Cell text
/// always wraps (`WrapMode::Square`).
pub(crate) fn cell_text_box(cell: &table::TableCell, font_cache: &FontCache) -> (f64, f64, f64) {
    let block_h =
        stack_height(&cell.paragraphs, cell.text_w, WrapMode::Square, font_cache);
    let avail = (cell.h - (cell.text_y - cell.y) - (cell.text_y - cell.y)).max(0.0);
    let top = match cell.anchor {
        table::CellAnchor::Top => cell.text_y,
        table::CellAnchor::Center => cell.text_y + ((avail - block_h) / 2.0).max(0.0),
        table::CellAnchor::Bottom => cell.text_y + (avail - block_h).max(0.0),
    };
    (cell.text_x, top, cell.text_w)
}

/// Stroke a table cell's four edge borders (each an optional line). A border
/// line is drawn ON the cell edge (the cell box is the grid line, not an
/// inset). Mirrors the shape-outline stroke discipline, INCLUDING the dash
/// (`tcPr/lnX/prstDash` §20.1.10.48 is honoured, not painted solid — via the
/// same `stroke_dashed` the shape outlines and connectors use).
fn paint_cell_edges(p: &dyn Painter, cell: &table::TableCell) {
    let (x0, y0, x1, y1) = (cell.x, cell.y, cell.x + cell.w, cell.y + cell.h);
    let edges = [
        (&cell.border_t, (x0, y0), (x1, y0)),
        (&cell.border_b, (x0, y1), (x1, y1)),
        (&cell.border_l, (x0, y0), (x0, y1)),
        (&cell.border_r, (x1, y0), (x1, y1)),
    ];
    for (edge, from, to) in edges {
        let Some(o) = edge else { continue };
        p.set_stroke_style_str(&o.color);
        p.set_line_width(o.width_px);
        stroke_dashed(p, o, || {
            p.begin_path();
            p.move_to(from.0, from.1);
            p.line_to(to.0, to.1);
            p.stroke();
        });
    }
}
