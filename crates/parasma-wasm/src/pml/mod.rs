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
//! here paints that over what its template draws ([`artwork`]). Pages stream into the
//! Viewer's SHARED `pml_pages` (borrowed shared state, same discipline as SML — the
//! renderer holds NO back-reference to `Viewer`).

#![cfg_attr(not(test), allow(dead_code))]

mod artwork;
mod deck;
mod inherit;
pub(crate) mod links;
pub(crate) mod notes;
pub(crate) mod select;
pub(crate) mod shape;
pub(crate) mod table;
mod table_styles;
mod tree;

#[cfg(test)]
pub(crate) mod tests;

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use wasm_bindgen::JsValue;

use crate::engine::effect;
use crate::engine::fonts::FontCache;
use crate::engine::geom::{outside, trace_path};
use crate::engine::images::{draw_picture, ImageBytes, PartBytes, PictureStyle};
use crate::engine::paint::Painter;
use crate::engine::shape::{set_shape_fill_style, stroke_dashed, stroke_edge, ShapeFill, ShapePaint, AT_SHAPE};
use crate::engine::text_body;
use crate::engine::text_lines::{count_places, lay, paint_text, BodyHighlight};
use crate::engine::transform::{grown, Xywh};
use crate::engine::units::emu_to_px;

use shape::{SlideConnector, SlideObject, SlidePage};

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
    table_styles: table_styles::TableStyles,
    artwork: artwork::Artwork,
    /// What people wrote to the slides, if they did.
    written: Option<notes::Written>,
}

impl PmlRenderer {
    /// Reads a `.pptx`. One in the Strict class of the standard is read as the
    /// Transitional one that [`strict`](crate::repair::strict) makes of it.
    pub(crate) fn from_pptx(bytes: Vec<u8>) -> Result<Self, JsValue> {
        let bytes = crate::repair::strict::downgrade_strict_package(&bytes).unwrap_or(bytes);
        let deck::Deck { size, slides, images, charts, table_styles, unread, written } =
            deck::Deck::read(&bytes).ok_or_else(|| JsValue::from_str("pptx parse failed: no presentation in it can be read"))?;
        if let Some(first) = unread.first() {
            let (blank, all) = (unread.len(), slides.len());
            crate::console_warn(&format!("pptx: {blank} of {all} slides cannot be read and are blank, the first of them slide {}", first + 1));
        }
        Ok(PmlRenderer { slides, size, page_w: emu_to_px(size.0), page_h: emu_to_px(size.1), images, chart_xml: charts, table_styles, artwork: Default::default(), written })
    }

    /// The picture media bytes collected at load, keyed by slide-namespaced image
    /// key. The Viewer drains these into its shared `images` map (then JS decodes
    /// them to `ImageBitmap`s). Returns owned pairs (the renderer keeps none).
    pub(crate) fn take_images(&mut self) -> Vec<(String, ImageBytes)> {
        std::mem::take(&mut self.images)
    }

    /// The raw chart part XML collected at load, by the keys of the charts
    /// ([`shape::chart_key`]). The Viewer drains these into its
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

    /// The slides that a show passes over (`p:sld@show`, §19.3.1.38), from 0.
    pub(crate) fn hidden_slides(&self) -> impl Iterator<Item = usize> + '_ {
        self.slides.iter().enumerate().filter(|(_, slide)| slide.is_hidden).map(|(place, _)| place)
    }

    /// Whether any slide has notes of its speaker.
    pub(crate) fn has_notes(&self, fonts: &FontCache) -> bool {
        self.written.as_ref().is_some_and(|written| written.has_notes(&self.slides, fonts))
    }

    /// The notes of the slide `place` from 0, if there is a text in them.
    pub(crate) fn notes(&self, place: usize, fonts: &FontCache) -> Option<std::rc::Rc<notes::Notes>> {
        self.written.as_ref()?.notes(place, &self.slides, fonts)
    }

    /// The comments on the slides, in their order.
    pub(crate) fn comments(&self) -> Vec<notes::SlideComment> {
        self.written.as_ref().map(|written| written.comments((self.page_w, self.page_h))).unwrap_or_default()
    }

    /// Build all slide pages synchronously (test-only — the production path
    /// streams them through `run_layout` with abort/yield). Lets native tests pin
    /// the resolved geometry + text without a wasm event loop.
    #[cfg(test)]
    pub(crate) fn build_pages_for_test(&self, font_cache: &FontCache) -> Vec<SlidePage> {
        self.slides.iter().map(|slide| shape::build_slide_page(slide, self.size, &self.table_styles, font_cache)).collect()
    }

    /// The fonts that the deck asks for, by the names that it has for them: those of its
    /// texts ([`shape::faces`]) and table styles, and the two for Latin text of each theme. JS
    /// loads them, or fonts that stand in for them, before the layout.
    pub(crate) fn font_families(&self) -> Vec<String> {
        let mut set: HashSet<String> = self.table_styles.faces().map(str::to_owned).collect();
        // The slides of a template share its fonts.
        let mut templates = HashSet::new();
        for slide in &self.slides {
            let theme = [&slide.theme.fonts.major_latin, &slide.theme.fonts.minor_latin];
            set.extend(theme.into_iter().flatten().filter(|face| !face.is_empty()).cloned());
            let artwork = slide.artwork().into_iter().filter(|art| templates.insert(art.as_ptr()));
            for items in artwork.chain([&slide.items[..]]) {
                shape::faces(items, slide, &mut |face| {
                    set.insert(face);
                });
            }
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
        self.artwork.clear();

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

    /// Paint slide page `idx`: its background, what its template draws on it, then its objects
    /// in their order.
    /// `clip == None` is the whole slide. With a window, an object outside of it
    /// is left out ([`Self::paint_object`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_page_clipped(
        &self,
        idx: usize,
        pml_pages: &RefCell<Vec<SlidePage>>,
        font_cache: &FontCache,
        chart_xml: &RefCell<HashMap<String, PartBytes>>,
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

        // Each object over those before it. A search numbers its matches in the same order
        // (`search_pml_slide`), those of what lies outside the window among them.
        let paint = ObjectPaint { p, clip, fonts: font_cache, charts: &chart_xml.borrow(), search, slide: idx, is_artwork: false };
        self.paint_artwork(&ObjectPaint { search: None, is_artwork: true, ..paint })?;
        let mut matched_so_far = 0;
        for object in &page.objects {
            matched_so_far += self.paint_object(&paint, object, matched_so_far)?;
        }

        // Selection overlay — the ADDITIVE selection passes, painted LAST so they
        // read over the glyphs (translucent fill) / around the picture (outline).
        // Each fires only when a selection/object is set for THIS slide, so a
        // no-selection render emits zero extra draws and stays byte-identical.
        select::paint_selection_pass(p, page, idx, selection, font_cache);
        select::paint_object_outline_pass(p, page, idx, selected_object);
        Ok(())
    }

    /// Paints what the template of the slide draws on it ([`artwork`]).
    ///
    /// Guessed: it has the colours of the slide's mapping (`p:clrMapOvr`, §19.3.1.7), as the
    /// background of a template has.
    fn paint_artwork(&self, paint: &ObjectPaint) -> Result<(), JsValue> {
        let Some(slide) = self.slides.get(paint.slide) else { return Ok(()) };
        let build = |item: &_| shape::build_object(item, slide, self.size, &self.table_styles, paint.fonts);
        for art in slide.artwork().into_iter().filter(|art| !art.is_empty()) {
            for kept in self.artwork.of(art, &slide.theme, &build).iter() {
                match kept {
                    artwork::Kept::Laid(object) => self.paint_object(paint, object, 0)?,
                    artwork::Kept::Numbered(place) => build(&art[*place]).map_or(Ok(0), |object| self.paint_object(paint, &object, 0))?,
                };
            }
        }
        Ok(())
    }

    /// Paints `object`, or nothing of it where it misses the window, each part of it by the
    /// upright box that it covers once turned. Gives the number of matches in it.
    fn paint_object(&self, paint: &ObjectPaint, object: &SlideObject, matched_so_far: usize) -> Result<usize, JsValue> {
        let &ObjectPaint { p, clip, fonts, charts, search, slide, is_artwork } = paint;
        let shows = |(x, y, w, h): Xywh| crate::cull::keep(clip, x, y, x + w, y + h);
        match object {
            // Cropped, faded, outlined and turned by its style. One without a bitmap is a
            // grey box, which says that something is missing, but not on each slide.
            SlideObject::Picture(pic) => {
                if shows(grown(pic.transform().bounds(pic.frame()), PictureStyle::margin(pic.style.as_deref(), (pic.w, pic.h)))) {
                    if is_artwork {
                        p.leave_missing_images(true);
                    }
                    let _ = draw_picture(p, &pic.image_key, pic.frame(), pic.style.as_deref());
                    if is_artwork {
                        p.leave_missing_images(false);
                    }
                }
                Ok(0)
            }
            SlideObject::Shape(sh) => {
                // Its text can be larger than its box.
                let drawn = grown(sh.transform.bounds(sh.frame()), sh.paint.ink_margin((sh.w, sh.h)));
                if !shows(drawn) && !shows(sh.text_transform.bounds(sh.covers)) {
                    return Ok(count_places(&sh.paragraphs, search));
                }
                // The geometry, its fill and its outline turn with the shape
                // (`a:xfrm`, §20.1.7.6): drawn upright under the shape's turn,
                // the outline over the fill and both under the text.
                sh.transform.paint(p, || {
                    let painted = sh.paint.paint_fill(p, sh.frame());
                    sh.paint.paint_outline(p, sh.frame(), painted);
                    Ok(())
                })?;

                // The text is laid upright in the frame and drawn under its own turn.
                //
                // Deviation, declared: text turned by `bodyPr@rot`, or held upright
                // in a turned shape, is laid out across the unturned frame, not
                // re-wrapped to the box it then stands in; not measured.
                let laid = lay(&sh.paragraphs, &sh.room, fonts);
                sh.text_transform.paint(p, || paint_text(p, &laid, fonts, search, matched_so_far))
            }
            // Its stroke and its arrowheads reach past its box, so it is painted wherever
            // the window is.
            SlideObject::Line(line) => {
                paint_line(p, line);
                Ok(0)
            }
            // The fills of all cells, then the lines, which lie half on the cell on either side,
            // then the texts, which can be larger than their cells.
            SlideObject::Table(table) => {
                table.behind.paint_fill(p, table.frame);
                for cell in table.cells.iter().filter(|cell| cell.fill.is_some() && shows(cell.frame())) {
                    ShapePaint { fill: cell.fill.clone(), ..Default::default() }.paint_fill(p, cell.frame());
                }
                for line in table.lines.iter().filter(|line| shows(line.bounds())) {
                    stroke_edge(p, &line.line, line.side, line.from, line.to);
                }
                let mut matched = 0;
                for cell in &table.cells {
                    if !shows(cell.frame()) && !shows(cell.turn.bounds(cell.covers)) {
                        matched += count_places(&cell.paragraphs, search);
                        continue;
                    }
                    let laid = lay(&cell.paragraphs, &cell.room, fonts);
                    matched += cell.turn.paint(p, || paint_text(p, &laid, fonts, search, matched_so_far + matched))?;
                }
                Ok(matched)
            }
            // The part of a chart is the same in all formats (§21.2). One that cannot be
            // read, or has no series, draws nothing.
            SlideObject::Chart(chart) => {
                let part = charts.get(&chart.chart_key).filter(|_| shows(chart.transform.bounds(chart.frame())));
                if let Some(part) = part {
                    let _ = chart.transform.paint(p, || {
                        let (x, y, w, h) = chart.frame();
                        crate::chart::with_scheme(self.chart_scheme(slide), || crate::chart::render_chart(part, p, x, y, w, h));
                        Ok(())
                    });
                }
                Ok(0)
            }
        }
    }
}

/// What [`PmlRenderer::paint_object`] paints with, on the slide `slide`.
#[derive(Clone, Copy)]
struct ObjectPaint<'a> {
    p: &'a dyn Painter,
    clip: Option<&'a crate::cull::Rect>,
    fonts: &'a FontCache,
    charts: &'a HashMap<String, PartBytes>,
    search: Option<&'a BodyHighlight<'a>>,
    slide: usize,
    /// Whether the objects are those of the template.
    is_artwork: bool,
}

/// Paints a connector (`p:cxnSp`, §19.3.1.19): strokes its path with its dash, then fills the
/// arrowheads at its ends in the same colour. Each is in px from the corner of its box, under
/// the turn of that.
///
/// A connector IS its line, so the line and its arrowheads all cast its shadow
/// (§20.1.8.45). Declared: canvas casts one per draw where §20.1.8.26 shadows the
/// connector composited, so the shadow darkens slightly where an arrowhead overlaps the
/// line's end.
fn paint_line(p: &dyn Painter, line: &SlideConnector) {
    let _ = line.transform.paint(p, (line.x, line.y, line.w, line.h), || {
        let draw = |p: &dyn Painter| {
            p.begin_path();
            trace_path(p, &line.path, AT_SHAPE);
            p.set_stroke_style_str(&line.outline.color);
            p.set_line_width(line.outline.width_px);
            stroke_dashed(p, &line.outline, || p.stroke());
            p.set_fill_style_str(&line.outline.color);
            for head in [&line.head_arrow, &line.tail_arrow].into_iter().flatten() {
                p.begin_path();
                trace_path(p, head, AT_SHAPE);
                p.fill();
            }
            Ok::<(), JsValue>(())
        };
        let ink = || {
            let (pen, size) = (line.outline.width_px / 2.0, (line.w, line.h));
            let heads = [&line.head_arrow, &line.tail_arrow].into_iter().flatten().map(|head| &head[..]);
            effect::with_corners((pen + outside([&line.path[..]], size)).max(outside(heads, size)), pen)
        };
        if !line.effects.draw(p, (line.x, line.y, line.w, line.h), line.outline.width_px / 2.0, ink, |p, _| draw(p))? {
            p.save();
            let _ = p.translate(line.x, line.y);
            let _ = effect::cast(p, line.effects.shadow.as_ref(), || draw(p));
            p.restore();
        }
        Ok(())
    });
}
