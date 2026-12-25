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
//! The renderer owns the parsed presentation + the original `.pptx` bytes. The
//! high-level `SlideLayout` struct exposes only path/name/type (NOT `cSld`/
//! `spTree`) and `Presentation::read_part` is private, so resolving an inherited
//! placeholder box requires reading the layout part XML ourselves: every
//! load-time self-parse reads through ONE shared `engine::opc::OpcPackage` per
//! byte image and parses each layout via the generated
//! `SlideLayout::from_xml` (a self-parse, so the fork needs no new
//! accessor). Pages stream into the Viewer's SHARED `pml_pages`
//! (borrowed shared state, same discipline as SML — the renderer holds
//! NO back-reference to `Viewer`).

#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod diagram;
pub(crate) mod links;
pub(crate) mod select;
pub(crate) mod shape;
pub(crate) mod table;

#[cfg(test)]
pub(crate) mod tests;

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::Cursor;

use wasm_bindgen::JsValue;

use crate::engine::effect;
use crate::engine::fonts::{theme_colors, FontCache};
use crate::engine::geom::trace_path;
use crate::engine::images::{plain_path, ImageBytes, MediaParts, PartBytes};
use crate::engine::opc;
use crate::engine::paint::Painter;
use crate::engine::raw_xml::scan_attr_str;
use crate::engine::shape::{set_linear_gradient_fill_style, stroke_dashed, AT_SHAPE};
use crate::engine::text_body::{
    self, count_paragraph_matches, paint_paragraph_stack, stack_height, BodyHighlight, BodyTheme, VAnchor, WrapMode,
};
use crate::engine::transform::GroupTransform;
use crate::engine::typed_xml::{read_element, xml_reader};
use crate::engine::units::emu_to_px;

use ooxml_dml::ext::TextParagraphExt;
use ooxml_pml::ext::{GroupShapeExt, ShapeExt};

use shape::{LayoutGeom, SlidePage};

/// Default slide size in EMU when `p:sldSz` is absent: 9144000 × 6858000, the
/// 4:3 `screen4x3` size (§19.2.1.39).
const DEFAULT_SLD_CX_EMU: i64 = 9_144_000;
const DEFAULT_SLD_CY_EMU: i64 = 6_858_000;

// The officeDocument + theme relationship types come from `opc::rel_type`
// (the fork already spells them; no format module keeps its own copy of
// either). The PML-specific types below are not among
// the fork's consts, so they stay here.
/// OPC relationship type for a slide-layout part (§19.3.1.39 / OPC rel types).
const REL_SLIDE_LAYOUT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout";
/// OPC relationship type for a slide part.
const REL_SLIDE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
/// OPC relationship type for a slide-master part (§19.3.1.42 / OPC rel types).
const REL_SLIDE_MASTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster";
/// Relationship type of a slide's notes.
const REL_NOTES_SLIDE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide";
/// OPC relationship type for the table-styles part (§21.1.3.11).
const REL_TABLE_STYLES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles";

/// One slide's parsed content + the layout geometry it inherits from. Built once
/// in `from_pptx`; `run_layout` turns each into a `SlidePage` when fonts are
/// loaded. Owned so the renderer needs no `&mut` at layout time.
struct SlideData {
    shapes: Vec<ooxml_pml::types::Shape>,
    /// Per-shape group transform (`p:grpSp`, §19.3.1.22), index-aligned with
    /// `shapes`. [`GroupTransform::IDENTITY`] for a top-level (un-grouped)
    /// shape; a `<p:grpSp>`-descendant carries where its groups, nested ones
    /// composed, put it: the mapping of its CHILD-space `a:xfrm` box to the
    /// frame it is drawn in, and the groups' turns of that frame.
    shape_transforms: Vec<GroupTransform>,
    /// Connection shapes (§19.3.1.19 `p:cxnSp`): the slide's connector
    /// lines (with dash + arrowheads), captured from `spTree.connectors()` at
    /// load. Empty for slides with no `cxnSp`.
    connectors: Vec<ooxml_pml::types::Connector>,
    /// Positioned picture draw items (§19.3.1.x `p:pic`), each carrying its EMU
    /// box + the slide-namespaced image key its bytes are stored under.
    pictures: Vec<shape::PictureItem>,
    /// Table draw items (DML `a:tbl` in a `p:graphicFrame`, §21.1.3): the parsed
    /// table paired with its graphicFrame `a:xfrm` box (captured at load while
    /// the fork `Presentation` is alive — `Slide::tables()` gives the table but
    /// not the frame box).
    tables: Vec<table::TableItem>,
    /// Chart draw items (DML chart part referenced from a `p:graphicFrame` via
    /// `c:chart@r:id`, §19.3.1.16 → §21.2): each carries the frame `a:xfrm` box
    /// (EMU) + the slide-namespaced chart-XML key its raw `c:chartSpace` bytes
    /// are stored under. Discovered by walking the same `graphic_frame` list the
    /// table walk uses (the fork's `chart_rel_ids()` gives the r:id but not the
    /// frame box, so we pair them ourselves).
    charts: Vec<shape::ChartItem>,
    layout: LayoutGeom,
    /// Slide background fill (solid or linear gradient), resolved at load from
    /// the slide → layout → master `cSld/bg/bgPr` chain (§19.3.1.2).
    /// `None` = no resolvable bg (blip/absent) → white default.
    bg: Option<shape::SlideBg>,
    /// Per-`<p:sp>` raw `<a:custGeom>…</a:custGeom>` markup, raw-scanned from
    /// the ORIGINAL (pre-repair-strip) slide bytes and keyed by spTree document
    /// order — i.e. `custgeom_paths[i]` belongs to `shapes[i]`. `Some(xml)` for a
    /// shape carrying a custom freeform (RULE 3 replaced it with a rect in the
    /// PARSED `shapes`, so we overlay the real path here); `None` otherwise. Empty
    /// for valid decks (no `<a:custGeom>` → no repair → nothing to scan).
    custgeom_paths: Vec<Option<String>>,
}

/// The PowerPoint renderer's document-specific state. Owns the parsed slides +
/// their inherited layout geometry + the slide-size-derived page box.
pub(crate) struct PmlRenderer {
    /// Per-slide parsed shapes + inherited layout placeholder geometry, in
    /// `p:sldIdLst` order.
    slides: Vec<SlideData>,
    /// Slide size in EMU (§19.2.1.39) — feeds the page box AND the
    /// default-placeholder-box derivation.
    sld_cx_emu: i64,
    sld_cy_emu: i64,
    /// Page width/height in CSS px (slide size, EMU → px).
    page_w: f64,
    page_h: f64,
    /// Picture media bytes collected from the slide rels at load, keyed by the
    /// slide-namespaced image key (`pml::{slideIdx}::{relId}`). The Viewer pulls
    /// these into its shared `images` map so the JS decode pipeline turns them
    /// into `ImageBitmap`s (mirrors the WML/SML extract-at-load contract).
    images: Vec<(String, ImageBytes)>,
    /// Raw chart part XML collected from the slide rels at load, keyed by the
    /// slide-namespaced chart key (`chart::pml::{slideIdx}::{relId}`). The Viewer
    /// drains these into its shared `chart_xml` map; `render_page_clipped` feeds the
    /// bytes to the SHARED `crate::chart::render_chart` (the pptx chart part is
    /// the same `c:chartSpace` schema WML/SML render — §21.2, format-agnostic).
    chart_xml: Vec<(String, PartBytes)>,
    /// The presentation's resolved colour theme (master `<p:clrMap>` + theme
    /// `<a:clrScheme>`). Threaded into `build_slide_page` so `<a:schemeClr>`
    /// fills/text/lines resolve to real theme colours. Default (empty) when the
    /// master/theme parts can't be self-parsed — then `schemeClr` → `None` (scheme
    /// colours drop out).
    theme: BodyTheme,
    /// The presentation's parsed table-style table (`ppt/tableStyles.xml`,
    /// §21.1.3.11), self-parsed once (the same OPC route as the theme part).
    /// Threaded into `build_slide_page` → `build_slide_table` so a table's
    /// `<a:tableStyleId>` resolves header/banding/etc. Empty when the part
    /// is absent / unparsable → every table renders the plain hairline grid.
    table_styles: table::TableStyles,
    /// The slide master's placeholder geometry — the THIRD §19.7.10
    /// inheritance tier (own xfrm → layout → master → sldSz default). Captured
    /// by the same master self-parse that feeds `theme`. Empty on a parse miss.
    master_geom: LayoutGeom,
    /// The master `<p:txStyles>` per-role list styles (§19.3.1.52) — the
    /// master layer of the rPr-less text-property chain. Empty on a parse miss.
    master_txstyles: shape::MasterTextStyles,
}

impl PmlRenderer {
    /// Build a renderer from raw `.pptx` bytes. Parses the presentation
    /// (`Presentation::from_reader`), self-parses `p:sldSz` + each slide's
    /// inherited layout placeholder geometry through ONE shared
    /// [`opc::OpcPackage`] per byte image (the fork exposes neither
    /// `slide_size()` nor a public layout-part reader, hence the
    /// self-parse), and owns the parsed slide
    /// shapes for layout-time page building.
    pub(crate) fn from_pptx(bytes: Vec<u8>) -> Result<Self, JsValue> {
        // (0) Tolerant parse (RULE 3): try the ORIGINAL bytes; ONLY on a
        // missing-attribute failure (the custGeom `<a:moveTo>`/`<a:lnTo>` x-attr
        // codegen bug) do we strip every `<a:custGeom>` to a rect placeholder and
        // re-parse. The repaired bytes (if any) then drive BOTH the OPC geometry
        // self-parse and the fork Presentation, so the two stay consistent. Valid
        // decks parse on the first attempt and never reach the repair.
        let mut package = opc::OpcPackage::open(&bytes);
        if package.as_mut().is_some_and(parses_too_much_again) {
            return Err(JsValue::from_str("pptx refused: many of its slides are the same one"));
        }
        let (parsed_slides, repaired) = parse_presentation_tolerant(&bytes)?;

        // (0b) ONE shared OPC open per BYTE IMAGE. Up to two images are
        // live per deck — the EFFECTIVE bytes (original, or RULE-3 custGeom-
        // repaired: sites 1/1b/1b'/1d/4/5 + the diagram walk read these, staying
        // consistent with the fork `Presentation`) and the ORIGINAL pre-repair
        // bytes (the custGeom scan MUST read these — RULE 3 replaced the real
        // freeform paths with rect placeholders in the effective image). When no
        // repair fired there is one image and the effective package serves
        // both; `None` (unopenable) hands every pass its own empty default.
        let (mut opc_pkg, mut orig_pkg) = match &repaired {
            Some(repaired) => (opc::OpcPackage::open(repaired), package),
            None => (package, None),
        };

        // (1) Self-parse sldSz + per-slide layout geometry from our own OPC view
        // of the (possibly repaired) bytes.
        let (sld_cx_emu, sld_cy_emu, layout_geoms, slide_paths) =
            parse_opc_geometry(opc_pkg.as_mut())
                .unwrap_or((DEFAULT_SLD_CX_EMU, DEFAULT_SLD_CY_EMU, Vec::new(), Vec::new()));

        // (1b) Self-parse the colour theme (master clrMap + theme clrScheme) and
        // each slide's resolved background colour (slide → layout → master).
        // An empty theme (parse miss) leaves every schemeClr → None (scheme
        // colours drop out).
        let (theme, slide_backgrounds, master_geom, master_txstyles) =
            parse_opc_theme(opc_pkg.as_mut(), &slide_paths);

        // (1b') Table styles: self-parse `ppt/tableStyles.xml`. Empty on
        // absence/parse miss → every table renders unstyled (the plain
        // hairline grid).
        let table_styles = parse_opc_table_styles(opc_pkg.as_mut());

        // (1c) Raw-scan each slide's ORIGINAL (pre-repair-strip) part for
        // per-`<p:sp>` `<a:custGeom>` markup, keyed by spTree document order so it
        // lines up with `s.shapes()`. RULE 3 replaced these custGeoms with rect
        // placeholders in the PARSED shapes (the fork parse bug is live), so the
        // real freeform paths only exist in the original bytes. When NO repair
        // fired (a valid deck), the effective package IS the original view and
        // the scan finds nothing.
        let slide_custgeoms = parse_opc_custgeom(
            if orig_pkg.is_some() { orig_pkg.as_mut() } else { opc_pkg.as_mut() },
            &slide_paths,
        );

        // (3) Pair each slide (sldIdLst order) with its layout geometry (same
        // order — both walk the presentation rels / sldIdLst identically) and its
        // positioned picture items (§19.3.1.x `p:pic`, EMU box + namespaced image
        // key). A slide with no matching layout geom gets an empty map (shapes
        // then fall back to their own xfrm or the sldSz-derived default).
        //
        // We ALSO record, per slide, the (image_key → slide_path, rel_id) tuples
        // so a single OPC pass below can resolve each picture's media bytes
        // through the same shared package handle `parse_opc_geometry` reads
        // (the renderer holds neither bytes nor the fork `Presentation`).
        use ooxml_pml::ext::PictureExt;
        let mut image_specs: Vec<(String, String, String)> = Vec::new(); // (key, slide_path, rel_id)
        let mut chart_specs: Vec<(String, String, String)> = Vec::new(); // (key, slide_path, rel_id)
        let slides: Vec<SlideData> = parsed_slides
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let rels = match (&mut opc_pkg, slide_paths.get(i)) {
                    (Some(pkg), Some(path)) => pkg.rels(path),
                    _ => Default::default(),
                };
                let links = links::SlideLinks { rels, slides: &slide_paths, place: i };
                let pictures = shape::slide_picture_items(s.pictures(), i, &theme, &|click| links.of(click));
                let mut tables = slide_table_items(&s);
                tables.iter_mut().for_each(|item| links.settle_table(&mut item.table));
                let charts = slide_chart_items(&s, i);
                // The slide part path comes from our OPC walk (the fork's
                // `slide_path()` is `pub(crate)`); `parse_opc_geometry` returns
                // paths in the SAME sldIdLst order as `slides()`, so index-pair.
                if let Some(slide_path) = slide_paths.get(i) {
                    for pic in s.pictures() {
                        if let Some(rel) = pic.embed_rel_id() {
                            image_specs.push((
                                shape::image_key(i, rel),
                                slide_path.clone(),
                                rel.to_string(),
                            ));
                        }
                    }
                    // Each chart r:id → (namespaced key, slide path, rel id) so a
                    // single OPC pass below resolves its chart part XML bytes.
                    for c in &charts {
                        if let Some(rel) = c.chart_key.rsplit("::").next() {
                            chart_specs.push((
                                c.chart_key.clone(),
                                slide_path.clone(),
                                rel.to_string(),
                            ));
                        }
                    }
                }
                // The slide's draw shapes = the top-level `p:sp` (identity
                // transform) FOLLOWED BY every `p:grpSp`-descendant `p:sp`,
                // flattened with where its groups put it, turns included
                // (nested groups compose). `Slide::shapes()` returns only the
                // top-level `sp`, so we walk the spTree's `group_shape` list
                // ourselves. Document order within: top-level first, then groups
                // (the painter's z-order floor — group clusters draw above the
                // slide bg; exact spTree interleaving is not modelled).
                let (mut shapes, mut shape_transforms) = collect_slide_shapes(&s);
                shapes.iter_mut().for_each(|shape| links.settle_shape(shape));
                // SmartArt diagram graphicFrames render via their pre-rendered
                // DrawingML fallback (`ppt/diagrams/drawingN.xml`). Each `dsp:sp`
                // becomes a `Shape` positioned by a frame-translate transform and
                // appended to the slide's draw list — flowing through the SAME
                // per-shape builder (geometry/fill/text) as top-level + grouped
                // shapes. Its raw custGeom (if any) is appended to `custgeom_paths`
                // index-aligned so the custGeom overlay applies. Table/chart graphicFrames
                // keep their own paths (diagram.rs filters on the diagram uri).
                let mut diagram_custgeoms: Vec<Option<String>> = Vec::new();
                if let Some(slide_path) = slide_paths.get(i) {
                    // Reads through the SHARED effective package (an earlier
                    // version re-opened the whole archive once per slide here).
                    for mut ds in diagram::slide_diagram_shapes(opc_pkg.as_mut(), slide_path) {
                        // The ids of its links are those of another part.
                        links::settle(&mut ds.shape, &|_| None);
                        shapes.push(ds.shape);
                        shape_transforms.push(ds.transform);
                        diagram_custgeoms.push(ds.custgeom);
                    }
                }
                // Extend the spTree-ordered custGeom overlay with the diagram
                // shapes' entries so `custgeom_paths[i]` stays aligned with
                // `shapes[i]` across both the slide shapes and the appended
                // diagram shapes.
                let mut custgeom_paths =
                    slide_custgeoms.get(i).cloned().unwrap_or_default();
                custgeom_paths.extend(diagram_custgeoms);
                SlideData {
                    shapes,
                    shape_transforms,
                    // The slide's `p:cxnSp` connection shapes, taken from the
                    // ALREADY-PARSED slide (`Slide::inner()` is public — the same
                    // accessor `collect_slide_shapes` uses for `group_shape`).
                    // An earlier version re-read and re-typed-parse every slide
                    // part a second time through the OPC package, on the premise
                    // that `inner` was private. It is not, and the re-parse cost
                    // 8.3 ms of a 44.6 ms 200-slide load (19%) to reproduce a
                    // value already in hand. Non-recursive (spTree direct
                    // children) exactly as before — grpSp connector recursion
                    // is still not done.
                    connectors: s.inner().common_slide_data.shape_tree.connectors().to_vec(),
                    pictures,
                    tables,
                    charts,
                    layout: layout_geoms.get(i).cloned().unwrap_or_default(),
                    bg: slide_backgrounds.get(i).cloned().flatten(),
                    custgeom_paths,
                }
            })
            .collect();

        // (4) Resolve each picture's media bytes from the slide rels (the same
        // shared package — its rels cache makes the per-spec lookups O(1)).
        // Missing / unreadable parts are skipped (the picture then paints a
        // placeholder).
        let images = resolve_picture_images(opc_pkg.as_mut(), &image_specs);
        // (5) Resolve each chart's raw `c:chartSpace` part XML the same way (the
        // chart part is fed AS-IS to the shared `render_chart`; an unresolved
        // chart draws nothing).
        let chart_xml = resolve_chart_xml(opc_pkg.as_mut(), &chart_specs);

        Ok(PmlRenderer {
            slides,
            sld_cx_emu,
            sld_cy_emu,
            page_w: emu_to_px(sld_cx_emu),
            page_h: emu_to_px(sld_cy_emu),
            images,
            chart_xml,
            theme,
            table_styles,
            master_geom,
            master_txstyles,
        })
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
        self.slides
            .iter()
            .map(|sd| {
                shape::build_slide_page(
                    &sd.shapes,
                    &sd.shape_transforms,
                    &sd.connectors,
                    &sd.pictures,
                    &sd.tables,
                    &sd.charts,
                    &sd.layout,
                    &self.master_geom,
                    &self.master_txstyles,
                    self.sld_cx_emu,
                    self.sld_cy_emu,
                    sd.bg.clone(),
                    &self.theme,
                    &self.table_styles,
                    &sd.custgeom_paths,
                    font_cache,
                )
            })
            .collect()
    }

    /// Every font family the deck paints with: the RESOLVED latin typeface
    /// of every run (theme `+mj-lt`/`+mn-lt` refs resolved — the literal ref
    /// string would miss the JS font-map), the theme major/minor latin seeds
    /// (mirroring the WML seed in `lib.rs::font_families_used`), and — script-
    /// aware, like WML's `collect_para_fonts` — the resolved East Asian /
    /// Complex Script slot family for runs that actually CONTAIN those scripts,
    /// so the heavy CJK font is fetched on-demand and Latin decks pay nothing.
    /// The JS font plan loads substitutes before layout, then the engine
    /// default backs anything unresolved — same contract as SML's
    /// `font_families`.
    pub(crate) fn font_families(&self) -> Vec<String> {
        use crate::engine::fonts::{text_has_complex, text_has_east_asia};
        use ooxml_dml::ext::TextRunExt;
        let mut set: HashSet<String> = HashSet::new();
        for f in [&self.theme.fonts.major_latin, &self.theme.fonts.minor_latin].into_iter().flatten() {
            if !f.is_empty() {
                set.insert(f.clone());
            }
        }
        // Any typeface the inheritance chain can hand an rPr-less run —
        // master txStyles + layout placeholder lstStyles + shape lstStyles
        // (theme refs resolved; the `+mj/+mn` common case folds into the seeds
        // above, a LITERAL chain typeface is seeded here).
        let mut seed_ls = |ls: &text_body::ListStyle| {
            for lvl in std::iter::once(&ls.def)
                .chain(ls.levels.iter().flatten())
            {
                if let Some(f) = lvl.latin.as_deref().and_then(|n| self.theme.fonts.resolve_ref(n))
                {
                    set.insert(f);
                }
            }
        };
        for ls in self.master_txstyles.list_styles() {
            seed_ls(ls);
        }
        for sd in &self.slides {
            for ls in sd.layout.list_styles() {
                seed_ls(ls);
            }
            for sp in &sd.shapes {
                if let Some(own) =
                    sp.text_body.as_deref().and_then(|tb| tb.lst_style.as_deref())
                {
                    seed_ls(&text_body::list_style_from(own, None));
                }
            }
        }
        for sd in &self.slides {
            for sp in &sd.shapes {
                for p in sp.paragraphs() {
                    for r in p.runs() {
                        let props = r.r_pr.as_deref();
                        if let Some(f) = text_body::run_explicit_latin(props, &self.theme) {
                            set.insert(f);
                        }
                        let text = r.text();
                        if text.is_empty() {
                            continue;
                        }
                        if text_has_east_asia(text) {
                            set.insert(text_body::run_doc_east_asia(props, &self.theme));
                        }
                        if text_has_complex(text) {
                            set.insert(text_body::run_doc_complex(props, &self.theme));
                        }
                    }
                }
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

        let mut count: u32 = 0;
        for sd in &self.slides {
            // Abort if a new document started loading (gen bumped). Never hold a
            // borrow across the await below; only read the Cell here.
            if layout_gen.get() != my_gen {
                break;
            }
            let page = shape::build_slide_page(
                &sd.shapes,
                &sd.shape_transforms,
                &sd.connectors,
                &sd.pictures,
                &sd.tables,
                &sd.charts,
                &sd.layout,
                &self.master_geom,
                &self.master_txstyles,
                self.sld_cx_emu,
                self.sld_cy_emu,
                sd.bg.clone(),
                &self.theme,
                &self.table_styles,
                &sd.custgeom_paths,
                font_cache,
            );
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

    /// The presentation theme as a chart scheme lookup (`chart::with_scheme`),
    /// text and background names through the master's colour map.
    pub(crate) fn chart_scheme(&self) -> impl Fn(&str) -> Option<String> + '_ {
        move |name| {
            let v = name.parse::<ooxml_dml::types::STSchemeColorVal>().ok()?;
            text_body::resolve_scheme_color(&v, &self.theme)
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

        // Slide background: the resolved `cSld/bg/bgPr` fill (slide → layout →
        // master; solid or linear/radial gradient), else white. A blip bg still
        // falls back to white.
        // The ONE slide-spanning background fill is reduced to the window ∩ slide
        // box under a windowed paint (`cull::bg_rect`) so its device extent stays
        // bounded by the SLICE at high zoom (offset alone leaves it slide-sized and
        // still overflows Skia). Gradient/radial keep their FULL-slide axis (the
        // gradient is sampled correctly over any sub-rect); only the fill rect
        // shrinks. `clip == None` → full slide box, byte-identical.
        let bg = crate::cull::bg_rect(clip, page.width, page.height);
        match &page.bg {
            Some(shape::SlideBg::Solid(hex)) => {
                p.set_fill_style_str(hex);
                if let Some((bx, by, bw, bh)) = bg {
                    p.fill_rect(bx, by, bw, bh);
                }
            }
            Some(shape::SlideBg::Gradient { stops, angle_deg }) => {
                if paint_bg_gradient(p, page.width, page.height, stops, *angle_deg, bg).is_err() {
                    // Gradient surface unavailable → first stop as a solid (the
                    // dominant colour beats white-on-white).
                    let hex = stops.first().map(|(_, h)| h.as_str()).unwrap_or("#ffffff");
                    p.set_fill_style_str(hex);
                    if let Some((bx, by, bw, bh)) = bg {
                        p.fill_rect(bx, by, bw, bh);
                    }
                }
            }
            Some(shape::SlideBg::Radial { stops, focus }) => {
                if paint_bg_radial(p, page.width, page.height, stops, *focus, bg).is_err() {
                    // Radial surface unavailable → the LAST stop as a solid (it
                    // covers most of a corner-focused page, so it is the dominant
                    // colour) — beats white-on-white.
                    let hex = stops.last().map(|(_, h)| h.as_str()).unwrap_or("#ffffff");
                    p.set_fill_style_str(hex);
                    if let Some((bx, by, bw, bh)) = bg {
                        p.fill_rect(bx, by, bw, bh);
                    }
                }
            }
            None => {
                p.set_fill_style_str("#ffffff");
                if let Some((bx, by, bw, bh)) = bg {
                    p.fill_rect(bx, by, bw, bh);
                }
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
                        crate::chart::with_scheme(self.chart_scheme(), || {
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

/// Collect a slide's draw shapes + their group transforms (§19.3.1.6). The
/// result is the top-level `p:sp` (each with `GroupTransform::IDENTITY`) followed
/// by every `p:grpSp`-descendant `p:sp` paired with where its groups put it,
/// from the slide root down ([`GroupTransform::within`]).
/// `Slide::shapes()` returns ONLY the top-level `sp`, so the group descendants
/// (which `build_slide_page` previously dropped → blank group slides) are walked
/// off the spTree's `group_shape` list here. The two returned vecs are index-
/// aligned. Shapes are cloned (owned by `SlideData`, the same as the prior
/// `s.shapes().to_vec()`).
fn collect_slide_shapes(
    slide: &ooxml_pml::Slide,
) -> (Vec<ooxml_pml::types::Shape>, Vec<GroupTransform>) {
    let mut shapes = Vec::new();
    let mut transforms = Vec::new();
    // Top-level shapes: identity transform (un-grouped).
    for sp in slide.shapes() {
        shapes.push(sp.clone());
        transforms.push(GroupTransform::IDENTITY);
    }
    // Group descendants: flatten each top-level `p:grpSp`, threading the
    // root→group cumulative transform onto each descendant `p:sp`.
    let mut grouped: Vec<(&ooxml_pml::types::Shape, GroupTransform)> = Vec::new();
    for g in &slide.inner().common_slide_data.shape_tree.group_shape {
        shape::flatten_group_shapes(g, GroupTransform::IDENTITY, &mut grouped);
    }
    for (sp, xform) in grouped {
        shapes.push(sp.clone());
        transforms.push(xform);
    }
    (shapes, transforms)
}

/// Collect a slide's table draw items (DML `a:tbl` inside a `p:graphicFrame`,
/// §21.1.3), pairing each parsed table with its containing graphicFrame `a:xfrm`
/// box.
///
/// `Slide::tables()` returns the parsed `CTTable`s in graphicFrame order (one
/// per frame that contains a `tbl` in its `extra_children`), but NOT the frame
/// `xfrm` — the table's position/size on the slide. So we walk the
/// `shape_tree.graphic_frame` list ourselves, keep only the frames that contain
/// a table node, and zip them positionally with `tables()` (both visit the same
/// frames in the same order). The frame box comes from `frame.xfrm.offset/
/// extents` (`p:graphicFrame/p:xfrm`, EMU — `Transform2D` off/ext are String
/// coordinates). A frame whose xfrm omits off/ext yields a (0,0)-origin item
/// (the grid is still sized by gridCol/tr sums; honest).
fn slide_table_items(slide: &ooxml_pml::Slide) -> Vec<table::TableItem> {
    let parsed = slide.tables();
    if parsed.is_empty() {
        return Vec::new();
    }
    // The frames that contain a table node, in document order — paired 1:1 with
    // `parsed` (the fork's extractor walks these same frames in the same order).
    let frames: Vec<&ooxml_pml::types::GraphicalObjectFrame> = slide
        .inner()
        .common_slide_data
        .shape_tree
        .graphic_frame
        .iter()
        .filter(|f| frame_has_table(f))
        .collect();

    parsed
        .iter()
        .enumerate()
        .map(|(i, tbl)| {
            let xfrm = frames.get(i).map(|f| f.xfrm.as_ref());
            let (off_x, off_y) = xfrm
                .and_then(|x| x.offset.as_deref())
                .map(|o| (parse_emu(&o.x), parse_emu(&o.y)))
                .unwrap_or((0, 0));
            table::TableItem {
                off_x,
                off_y,
                table: tbl.inner().clone(),
            }
        })
        .collect()
}

/// Collect a slide's chart draw items (a DML chart part referenced from a
/// `p:graphicFrame` via `c:chart@r:id`, §19.3.1.16 → §21.2), pairing each
/// chart's r:id with its containing graphicFrame `a:xfrm` box.
///
/// The fork's `Slide::chart_rel_ids()` returns the top-level chart r:ids but NOT
/// the frame box, nor charts inside groups, so we walk the graphic frames
/// ourselves: for each frame whose `extra_children` contain a `c:chart` element,
/// capture its r:id + the frame `xfrm` off/ext. A frame may carry MULTIPLE
/// charts (rare) — we emit one item per `c:chart`, all sharing that frame's box.
/// The chart key is slide-namespaced (`chart::pml::{slide_idx}::{relId}`) because
/// rel ids restart per slide.
fn slide_chart_items(slide: &ooxml_pml::Slide, slide_idx: usize) -> Vec<shape::ChartItem> {
    // Frames at the top of the shape tree, and inside groups (§19.3.1.22)
    // where their groups put them.
    fn frames<'a>(
        group: &'a ooxml_pml::types::GroupShape,
        xf: GroupTransform,
        out: &mut Vec<(&'a ooxml_pml::types::GraphicalObjectFrame, GroupTransform)>,
    ) {
        for f in &group.graphic_frame {
            out.push((f, xf));
        }
        for g in &group.group_shape {
            frames(g, xf.within(g.grp_sp_pr.transform.as_deref()), out);
        }
    }
    let mut all = Vec::new();
    frames(&slide.inner().common_slide_data.shape_tree, GroupTransform::IDENTITY, &mut all);
    let mut out = Vec::new();
    for (frame, xf) in all {
        let mut rel_ids = Vec::new();
        for n in &frame.extra_children {
            collect_chart_rel_ids(&n.node, &mut rel_ids);
        }
        if rel_ids.is_empty() {
            continue;
        }
        let xfrm = frame.xfrm.as_ref();
        let (off_x, off_y) = xfrm
            .offset
            .as_deref()
            .map(|o| (parse_emu(&o.x), parse_emu(&o.y)))
            .unwrap_or((0, 0));
        let (ext_cx, ext_cy) = xfrm
            .extents
            .as_deref()
            .map(|e| (e.cx, e.cy))
            .unwrap_or((0, 0));
        let b = xf.apply_box(off_x, off_y, ext_cx, ext_cy);
        // The frame turns by its own rotation, then with its groups.
        //
        // Deviation, declared: a frame's own flips are not read, so neither
        // mirrors its chart nor, as a vertical flip turns text, turns it half
        // round.
        let rot = crate::engine::transform::Transform::of_xfrm(Some(xfrm)).rot;
        for rel in rel_ids {
            out.push(shape::ChartItem {
                off_x: b.off_x,
                off_y: b.off_y,
                ext_cx: b.ext_cx,
                ext_cy: b.ext_cy,
                chart_key: shape::chart_key(slide_idx, &rel),
                transform: crate::engine::transform::Transform { rot, ..Default::default() },
                group: xf.turn,
            });
        }
    }
    out
}

/// Recursively collect `c:chart@r:id` (`r:id` of any `chart` element) from a raw
/// XML node tree — mirrors the fork's `collect_chart_and_smartart_ids` (chart
/// arm only; SmartArt `dgm:relIds` is deferred, no `pml-charts`). Namespace-
/// prefix agnostic on both the element local-name and the `id` attribute.
fn collect_chart_rel_ids(node: &ooxml_xml::RawXmlNode, out: &mut Vec<String>) {
    use ooxml_xml::RawXmlNode;
    if let RawXmlNode::Element(elem) = node {
        let local = elem.name.split(':').next_back().unwrap_or(&elem.name);
        if local == "chart" {
            for (attr_name, attr_val) in &elem.attributes {
                let attr_local = attr_name.split(':').next_back().unwrap_or(attr_name);
                if attr_local == "id" {
                    out.push(attr_val.clone());
                }
            }
        } else {
            for child in &elem.children {
                collect_chart_rel_ids(child, out);
            }
        }
    }
}

/// True when a graphicFrame's captured `extra_children` contain a table node
/// (`a:tbl`/`tbl`) — the same detection the fork's `find_table_in_node` uses to
/// decide a frame holds a table. Reading `extra_children` requires the
/// `extra-children` feature the `pml` feature arms.
fn frame_has_table(frame: &ooxml_pml::types::GraphicalObjectFrame) -> bool {
    frame
        .extra_children
        .iter()
        .any(|n| node_contains_table(&n.node))
}

/// Recursively search a raw XML node tree for a `tbl` element (namespace-prefix
/// agnostic — `a:tbl` or bare `tbl`).
fn node_contains_table(node: &ooxml_xml::RawXmlNode) -> bool {
    use ooxml_xml::RawXmlNode;
    match node {
        RawXmlNode::Element(elem) => {
            let local = elem.name.split(':').next_back().unwrap_or(&elem.name);
            if local == "tbl" {
                return true;
            }
            elem.children.iter().any(node_contains_table)
        }
        _ => false,
    }
}

/// Parse an `STCoordinate` (a String EMU value — `Transform2D` off/ext) to i64,
/// 0 on a non-numeric / absent value.
fn parse_emu(s: &str) -> i64 {
    s.trim().parse::<i64>().unwrap_or(0)
}

// ─── OPC self-parse (sldSz + per-slide layout placeholder geometry) ──────────

/// Resolve picture media bytes from the slide relationships through the load's
/// SHARED [`opc::OpcPackage`] (the rels cache means one slide's `.rels`
/// parses once no matter how many picture specs it carries). For each
/// `(image_key, slide_path, rel_id)` spec: read the slide's rels, find the embed
/// rel, resolve its target path, read the part, and derive the mime from the
/// extension. A spec whose rel/part is missing or unreadable is silently skipped
/// (the picture then paints a placeholder — honest). Deduplicates by key (a slide
/// reusing one image under several rel ids would still resolve each key once).
fn resolve_picture_images(
    pkg: Option<&mut opc::OpcPackage<'_>>,
    specs: &[(String, String, String)],
) -> Vec<(String, ImageBytes)> {
    if specs.is_empty() {
        return Vec::new();
    }
    let Some(pkg) = pkg else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(specs.len());
    let mut media = MediaParts::default();
    let mut seen = HashSet::new();
    for (key, slide_path, rel_id) in specs {
        if !seen.insert(key.clone()) {
            continue;
        }
        let resolved = (|| {
            let rel = pkg.rels(slide_path).get(rel_id).cloned()?;
            let part_path = opc::resolve_target(slide_path, &rel.target);
            media.picture(&part_path, key, &mut || pkg.read_part(&part_path))
        })();
        if let Some(img) = resolved {
            out.push((key.clone(), img));
        }
    }
    out
}

/// Resolve each chart's raw `c:chartSpace` part XML from the slide rels through
/// the load's SHARED [`opc::OpcPackage`] (the same route `resolve_picture_images`
/// uses). For each `(chart_key, slide_path, rel_id)`: read the slide's rels,
/// find the chart rel, resolve its target path, read the part bytes. A spec
/// whose rel/part is missing/unreadable is silently skipped (the chart then
/// draws nothing — honest). The bytes are handed AS-IS to the shared
/// `crate::chart::render_chart` (the pptx chart part is the standard DML chart
/// schema, §21.2). Deduplicates by key.
fn resolve_chart_xml(
    pkg: Option<&mut opc::OpcPackage<'_>>,
    specs: &[(String, String, String)],
) -> Vec<(String, PartBytes)> {
    if specs.is_empty() {
        return Vec::new();
    }
    let Some(pkg) = pkg else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(specs.len());
    let mut media = MediaParts::default();
    let mut seen = HashSet::new();
    for (key, slide_path, rel_id) in specs {
        if !seen.insert(key.clone()) {
            continue;
        }
        let resolved = (|| {
            let rel = pkg.rels(slide_path).get(rel_id).cloned()?;
            let part_path = opc::resolve_target(slide_path, &rel.target);
            media.part(&part_path, key, &mut || pkg.read_part(&part_path))
        })();
        if let Some(data) = resolved {
            out.push((key.clone(), data));
        }
    }
    out
}

/// Parse every slide of a `.pptx`, returning them alongside the EFFECTIVE bytes
/// (original, or custGeom-repaired) and the ORIGINAL bytes. Dispatch-on-FAILURE
/// (RULE 3): parse the original bytes; on a missing-attribute failure, apply the
/// custGeom strip and re-parse ONCE over the repaired bytes. A non-missing-
/// attribute failure (or a repair that finds no custGeom) surfaces the original
/// error unchanged — the valid-file happy path is never touched.
///
/// This returns the PARSED SLIDES, not a fresh `Presentation` for the
/// caller to drain. `Presentation::slides()` is uncached (`load_slide` re-reads
/// and re-parses each part on every call), so the previous shape — probe with
/// `slides()`, drop, hand back a second `Presentation`, caller calls `slides()`
/// again — parsed every slide part TWICE. Measured on a 200-slide synthetic
/// deck: 20.2 ms for the probe+re-parse pair against 9.3 ms for one parse, i.e.
/// 10.9 ms (24% of the whole load) spent producing a value that was dropped. It
/// also held three copies of the deck bytes at once; now the caller's is the
/// only one.
///
/// Returns the repaired bytes as well, if it was those that parsed.
fn parse_presentation_tolerant(bytes: &[u8]) -> Result<(Vec<ooxml_pml::Slide>, Option<Vec<u8>>), JsValue> {
    // First attempt on the original bytes.
    let first_err = match load_slides(bytes) {
        Ok(slides) => return Ok((slides, None)),
        Err(e) => e,
    };

    // Dispatch only on the missing-attribute class (the custGeom x-attr bug
    // surfaces as `Invalid content: x`). Other errors are real failures.
    if !is_missing_attr(&first_err) {
        return Err(JsValue::from_str(&format!("pptx parse failed: {first_err}")));
    }

    // Strip custGeom from every slide part, rebuild, re-parse once. The ORIGINAL
    // (pre-strip) bytes are kept so the custGeom pass can raw-scan the real `<a:custGeom>` paths
    // the strip just replaced with rect placeholders (RULE 3 stays — the fork
    // parse bug is live).
    let Some(repaired) = crate::repair::load_pptx_tolerant(bytes) else {
        return Err(JsValue::from_str(&format!("pptx parse failed: {first_err}")));
    };
    match load_slides(&repaired) {
        Ok(slides) => Ok((slides, Some(repaired))),
        Err(e) => Err(crate::repair::pml_custgeom_error(e)),
    }
}

/// The most bytes of parts that a presentation is parsed for over again. The
/// parser reads a slide, its notes, a master and a master's layout for each
/// relationship that names it, a hundred bytes each, and a slide is kept each
/// time, as tens of bytes for one of its own. PowerPoint writes one of them for
/// each, so in a real file there are none.
const MAX_REPEATED_BYTES: usize = 8 * 1024 * 1024;

/// Whether the parts that the parser reads over again come to more than
/// [`MAX_REPEATED_BYTES`].
fn parses_too_much_again(pkg: &mut opc::OpcPackage<'_>) -> bool {
    let mut seen = HashSet::new();
    let mut again = 0;
    let mut whole = |pkg: &mut opc::OpcPackage<'_>, path: &str| {
        if !seen.insert(path.to_string()) {
            // An empty one still takes the time to find it.
            again += 1024 + pkg.read_part(path).map_or(0, |bytes| bytes.len());
        }
        again > MAX_REPEATED_BYTES
    };
    let resolve = |part: &str, target: &str| plain_path(&opc::resolve_target(part, target));
    let presentation = resolve("", &pkg.office_document_target().unwrap_or_default());
    for rel in pkg.rels(&presentation).iter() {
        let inner = match rel.relationship_type.as_str() {
            REL_SLIDE => REL_NOTES_SLIDE,
            REL_SLIDE_MASTER => REL_SLIDE_LAYOUT,
            _ => continue,
        };
        let path = resolve(&presentation, &rel.target);
        if whole(pkg, &path)
            || pkg.rels(&path).iter().any(|rel| rel.relationship_type == inner && whole(pkg, &resolve(&path, &rel.target)))
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
thread_local! {
    /// `Presentation::slides()` calls performed on THIS thread — the
    /// parse-once pin, mirroring [`opc::OPEN_COUNT`]'s discipline (thread-local,
    /// not a process atomic, so parallel tests never see each other's loads).
    /// A valid deck must reach exactly ONE; a RULE-3-repaired deck two (the
    /// failed original attempt, then the repaired one).
    pub(crate) static SLIDE_PARSE_COUNT: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Build a `Presentation` over `bytes` and parse every slide. A missing-attribute
/// slide-parse failure surfaces here, where [`parse_presentation_tolerant`]'s
/// dispatch can react to it. The `Presentation` is dropped on return — the
/// slides are owned values.
fn load_slides(bytes: &[u8]) -> Result<Vec<ooxml_pml::Slide>, ooxml_pml::Error> {
    #[cfg(test)]
    SLIDE_PARSE_COUNT.with(|c| c.set(c.get() + 1));
    ooxml_pml::Presentation::from_reader(Cursor::new(bytes))?.slides()
}

/// `true` when `err` is the strict missing-required-attribute failure (the
/// custGeom x-attr codegen bug). The pml boundary maps
/// `ParseError::MissingAttribute` to `Error::Invalid(_)`.
fn is_missing_attr(err: &ooxml_pml::Error) -> bool {
    matches!(err, ooxml_pml::Error::Invalid(_))
}

/// Extract (1) the `p:sldSz` slide size and (2) per-slide inherited layout
/// placeholder geometry from the shared OPC view of the (possibly repaired)
/// bytes, in `p:sldIdLst` order so the result aligns index-for-index with the
/// fork's `Presentation::slides()`. Returns `None` on any structural read
/// error (the caller then uses defaults — graceful, mirroring the fork's
/// `if let Ok` tolerance for masters/layouts).
fn parse_opc_geometry(
    pkg: Option<&mut opc::OpcPackage<'_>>,
) -> Option<(i64, i64, Vec<LayoutGeom>, Vec<String>)> {
    let pkg = pkg?;

    // Root rels → presentation part path.
    let presentation_path = pkg.office_document_target()?;

    // presentation.xml → sldSz + slide rId order.
    let pres_xml = pkg.read_part(&presentation_path)?;
    let (cx, cy) = scan_sld_sz(&pres_xml);
    let slide_rids = scan_sld_id_lst(&pres_xml);

    // presentation rels → rId → slide part path. `try_rels`: a GARBLED
    // presentation `.rels` bails to full defaults (an absent one proceeds
    // empty) — a stricter posture than every other consumer's.
    let pres_rels = pkg.try_rels(&presentation_path)?;

    // Build (rId → slide path) for slide rels.
    let mut rid_to_slide: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for rel in pres_rels.iter() {
        if rel.relationship_type == REL_SLIDE {
            let path = opc::resolve_target(&presentation_path, &rel.target);
            rid_to_slide.insert(rel.id.clone(), path);
        }
    }

    // For each slide (in sldIdLst order) resolve its part path + layout part and
    // parse the placeholder geometry. Missing layout / unreadable part → empty
    // geom. `slide_paths` is collected in the SAME order so the caller can pair a
    // slide index to its part path (the fork's `slide_path()` is `pub(crate)`).
    let mut geoms = Vec::with_capacity(slide_rids.len());
    let mut slide_paths: Vec<String> = Vec::with_capacity(slide_rids.len());
    for rid in &slide_rids {
        let slide_path = rid_to_slide.get(rid).cloned().unwrap_or_default();
        slide_paths.push(slide_path.clone());
        let geom = (|| {
            if slide_path.is_empty() {
                return None;
            }
            let layout_rel = pkg.rels(&slide_path).get_by_type(REL_SLIDE_LAYOUT).cloned()?;
            let layout_path = opc::resolve_target(&slide_path, &layout_rel.target);
            let layout_xml = pkg.read_part(&layout_path)?;
            parse_layout_geom(&layout_xml)
        })()
        .unwrap_or_default();
        geoms.push(geom);
    }

    Some((cx, cy, geoms, slide_paths))
}

/// For each slide part (in `slide_paths` / sldIdLst order), raw-scan its
/// per-`<p:sp>` `<a:custGeom>` markup. `pkg` MUST be the package over the
/// ORIGINAL (pre-repair-strip) byte image — when a RULE-3 repair fired that is
/// a distinct `OpcPackage` from the effective one every other pass reads
/// (the two-package case); with no repair the caller hands the shared
/// effective package. Returns one `Vec<Option<String>>` per slide, keyed by
/// spTree document order so `result[slide][shapeIdx]` aligns with
/// `Slide::shapes()[shapeIdx]`. A missing/unreadable part → an empty vec
/// for that slide (every shape then keeps its rect). Never errors (graceful).
fn parse_opc_custgeom(
    pkg: Option<&mut opc::OpcPackage<'_>>,
    slide_paths: &[String],
) -> Vec<Vec<Option<String>>> {
    let mut out = Vec::with_capacity(slide_paths.len());
    let Some(pkg) = pkg else {
        return vec![Vec::new(); slide_paths.len()];
    };
    for path in slide_paths {
        let scanned = if path.is_empty() {
            Vec::new()
        } else {
            pkg.read_part_string(path)
                .map(|xml| scan_shape_custgeoms(&xml))
                .unwrap_or_default()
        };
        out.push(scanned);
    }
    out
}

/// Walk a slide part's `<p:spTree>` and return, per direct-child `<p:sp>` (in
/// document order — matching the fork's non-recursive `GroupShape::shapes()`),
/// the raw `<a:custGeom>…</a:custGeom>` slice it contains, or `None`. Shapes
/// nested inside a `<p:grpSp>` are NOT emitted (the fork's `shapes()` is
/// non-recursive; grouped shapes get no overlay), so we track group depth and
/// only capture top-level `<p:sp>`.
fn scan_shape_custgeoms(xml: &str) -> Vec<Option<String>> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = false;
    let mut buf = Vec::new();

    let mut out: Vec<Option<String>> = Vec::new();
    let mut grp_depth = 0i32; // nested <p:grpSp> depth (spTree itself excluded)
    // When inside a top-level <p:sp>, the byte offset where it began (to slice
    // its raw markup for a custGeom search).
    let mut sp_start: Option<usize> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                match e.local_name().as_ref() {
                    b"grpSp" => grp_depth += 1,
                    b"sp" if grp_depth == 0 && sp_start.is_none() => {
                        // Position of this <p:sp>'s '<' in the source.
                        sp_start = Some(reader.buffer_position() as usize - e.len() - 2);
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"grpSp" => grp_depth = (grp_depth - 1).max(0),
                b"sp" if grp_depth == 0 => {
                    if let Some(start) = sp_start.take() {
                        let end = reader.buffer_position() as usize;
                        let span = xml.get(start..end).unwrap_or("");
                        out.push(extract_custgeom(span));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// Slice the first `<a:custGeom>…</a:custGeom>` element out of a `<p:sp>` span,
/// or `None`. Numeric coordinates need no entity decoding (raw byte slice).
fn extract_custgeom(sp_xml: &str) -> Option<String> {
    let open = sp_xml.find("<a:custGeom")?;
    let after = &sp_xml[open..];
    after.find("</a:custGeom>").map(|close| after[..close + "</a:custGeom>".len()].to_string())
}

/// Parse a slide-layout part's XML into a [`LayoutGeom`] via the generated
/// `SlideLayout` parser, walking `cSld/spTree` placeholders. Returns `None` on
/// a parse error (caller treats as empty geom — graceful, like the fork's layout
/// tolerance).
fn parse_layout_geom(xml: &[u8]) -> Option<LayoutGeom> {
    let layout: ooxml_pml::types::SlideLayout = read_element(xml_reader(xml), b"sldLayout")?;
    Some(shape::layout_placeholder_geom(&layout.common_slide_data.shape_tree.shape))
}

/// Scan `<p:sldSz cx="…" cy="…">` (§19.2.1.39) out of the presentation part. A
/// raw byte scan suffices: `read_part` returns the INFLATED XML. Falls back to
/// the 4:3 default if absent/garbled.
fn scan_sld_sz(xml: &[u8]) -> (i64, i64) {
    let text = String::from_utf8_lossy(xml);
    let Some(start) = text.find("<p:sldSz") else {
        return (DEFAULT_SLD_CX_EMU, DEFAULT_SLD_CY_EMU);
    };
    let tag = &text[start..text[start..].find('>').map(|e| start + e).unwrap_or(text.len())];
    let cx = scan_attr_i64(tag, "cx").unwrap_or(DEFAULT_SLD_CX_EMU);
    let cy = scan_attr_i64(tag, "cy").unwrap_or(DEFAULT_SLD_CY_EMU);
    (cx, cy)
}

/// Scan the `r:id` of every `<p:sldId …>` inside `<p:sldIdLst>` in document
/// order (§19.3.1.42). Mirrors the fork's `parse_presentation_slides` ordering
/// so geometry-by-index aligns with `Presentation::slides()`.
fn scan_sld_id_lst(xml: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(xml);
    let Some(lst_start) = text.find("<p:sldIdLst") else {
        return Vec::new();
    };
    let lst_end = text[lst_start..]
        .find("</p:sldIdLst>")
        .map(|e| lst_start + e)
        .unwrap_or(text.len());
    let section = &text[lst_start..lst_end];
    let mut rids = Vec::new();
    let mut rest = section;
    while let Some(p) = rest.find("<p:sldId") {
        let tag_start = p;
        let tag_end = rest[tag_start..]
            .find('>')
            .map(|e| tag_start + e)
            .unwrap_or(rest.len());
        let tag = &rest[tag_start..tag_end];
        if let Some(rid) = scan_attr_str(tag, "r:id") {
            rids.push(rid);
        }
        rest = &rest[tag_end.min(rest.len())..];
    }
    rids
}

/// Self-parse the presentation's colour theme: walk the FIRST slide master
/// (presentation rels → slideMaster) for its `<p:clrMap>` and its `<a:clrScheme>`
/// (master rels → theme), and ALSO resolve each slide's background colour from
/// the slide → layout → master `cSld/bg/bgPr/solidFill` chain. Mirrors the
/// `parse_opc_geometry` OPC discipline (one `Package` over the held bytes) and
/// the WML theme self-parse (raw string scan via [`extract_theme_color_hex`]).
///
/// EXTENDED for #61/#62 (same master part, no third
/// parse): the master XML this scan already reads is ALSO typed-parsed via the
/// generated `SlideMaster::from_xml` to capture (a) the master's placeholder
/// geometry (`LayoutGeom`, the §19.7.10 third inheritance tier) and (b) its
/// `<p:txStyles>` per-role list styles (§19.3.1.52 — the master layer of the
/// text-property chain). A typed-parse miss degrades both to empty (graceful).
///
/// Returns the resolved [`BodyTheme`] (empty on a master/theme miss → every
/// `schemeClr` resolves to `None`, so scheme colours drop out), a per-slide bg vec
/// aligned to `slide_paths`, the master placeholder geometry, and the master
/// txStyles. A single presentation-level theme/master is used (single
/// master in real decks); per-slide override is a follow-on.
fn parse_opc_theme(
    pkg: Option<&mut opc::OpcPackage<'_>>,
    slide_paths: &[String],
) -> (
    BodyTheme,
    Vec<Option<shape::SlideBg>>,
    LayoutGeom,
    shape::MasterTextStyles,
) {
    let empty = (
        BodyTheme::default(),
        vec![None; slide_paths.len()],
        LayoutGeom::default(),
        shape::MasterTextStyles::default(),
    );
    let Some(pkg) = pkg else {
        return empty;
    };

    // Presentation part path (root rels → officeDocument).
    let Some(presentation_path) = pkg.office_document_target() else {
        return empty;
    };

    // Presentation rels → first slideMaster part path.
    let Some(master_path) = pkg
        .rels(&presentation_path)
        .get_by_type(REL_SLIDE_MASTER)
        .map(|r| opc::resolve_target(&presentation_path, &r.target))
    else {
        return empty;
    };

    // Master part → <p:clrMap>.
    let master_xml = pkg.read_part_string(&master_path).unwrap_or_default();
    let clrmap = scan_clr_map(&master_xml);

    // #61/#62: typed-parse the SAME master XML once for its placeholder
    // geometry (the §19.7.10 third tier) + its `<p:txStyles>` (§19.3.1.52).
    let (master_geom, master_txstyles) = parse_master_styles(master_xml.as_bytes());

    // Master rels → theme part → <a:clrScheme> 12 slots (reuse the WML scan)
    // + <a:fontScheme> major/minor latin/ea/cs typefaces.
    let theme_xml = pkg
        .rels(&master_path)
        .get_by_type(opc::rel_type::THEME)
        .map(|r| opc::resolve_target(&master_path, &r.target))
        .and_then(|theme_path| pkg.read_part_string(&theme_path));
    let scheme = theme_xml.as_deref().map(theme_colors).unwrap_or_default();
    let fonts = theme_xml.as_deref().map(text_body::ThemeFontScheme::read).unwrap_or_default();

    let theme = BodyTheme { scheme, clrmap, fonts };

    // Master bg (theme-aware: a schemeClr master bg resolves now).
    let master_bg = scan_bg_fill(&master_xml, &theme);

    // Per-slide bg: slide → layout → master solid/gradient (first that resolves).
    let mut backgrounds = Vec::with_capacity(slide_paths.len());
    for slide_path in slide_paths {
        let bg = (|| -> Option<shape::SlideBg> {
            if slide_path.is_empty() {
                return None;
            }
            let slide_xml = pkg.read_part_string(slide_path)?;
            if let Some(bg) = scan_bg_fill(&slide_xml, &theme) {
                return Some(bg);
            }
            // Layout bg (the slide `.rels` is cache-shared with the geometry
            // walk — parsed once per load).
            let layout_rel = pkg.rels(slide_path).get_by_type(REL_SLIDE_LAYOUT).cloned();
            if let Some(layout_rel) = layout_rel {
                let layout_path = opc::resolve_target(slide_path, &layout_rel.target);
                if let Some(layout_xml) = pkg.read_part_string(&layout_path) {
                    if let Some(bg) = scan_bg_fill(&layout_xml, &theme) {
                        return Some(bg);
                    }
                }
            }
            // Master bg (already scanned).
            master_bg.clone()
        })()
        // A slide with no resolvable bg falls back to the master bg so a
        // master-level background still paints.
        .or_else(|| master_bg.clone());
        backgrounds.push(bg);
    }

    (theme, backgrounds, master_geom, master_txstyles)
}

/// Typed-parse a slide-master part for its placeholder geometry + `txStyles`
/// (#61/#62) via the generated `SlideMaster::from_xml` — the master twin of
/// [`parse_layout_geom`] (same reader-entry pattern, root `sldMaster`). The
/// geometry reuses [`shape::layout_placeholder_geom`] (a master `p:sp` is the
/// same `Shape` type); the txStyles map to per-role [`text_body::ListStyle`]s. A
/// parse miss returns both empty (graceful — placeholders then skip the master
/// tier and rPr-less runs keep the type-based defaults).
fn parse_master_styles(xml: &[u8]) -> (LayoutGeom, shape::MasterTextStyles) {
    let Some(master) = read_element::<ooxml_pml::types::SlideMaster>(xml_reader(xml), b"sldMaster") else {
        return Default::default();
    };
    let geom = shape::layout_placeholder_geom(&master.common_slide_data.shape_tree.shape);
    let read = |styles: &ooxml_dml::types::CTTextListStyle| text_body::list_style_from(styles, None);
    let txs = master.tx_styles.as_deref().map(|t| shape::MasterTextStyles {
        title: t.title_style.as_deref().map(read),
        body: t.body_style.as_deref().map(read),
        other: t.other_style.as_deref().map(read),
    });
    (geom, txs.unwrap_or_default())
}

/// Self-parse `ppt/tableStyles.xml` into a [`table::TableStyles`] lookup (see
/// §21.1.3.11) through the load's SHARED [`opc::OpcPackage`]. Resolves the
/// part via the presentation rels (`relationships/tableStyles`); falls back to
/// the conventional `ppt/tableStyles.xml` path when the rel is absent
/// (PowerPoint always writes the conventional path). An absent / unparsable
/// part yields an empty table → every table renders the plain hairline grid
/// (graceful, PML-gated).
fn parse_opc_table_styles(pkg: Option<&mut opc::OpcPackage<'_>>) -> table::TableStyles {
    let Some(pkg) = pkg else {
        return table::TableStyles::default();
    };

    // Presentation part path (root rels → officeDocument), then its rels →
    // tableStyles part; else the conventional `ppt/tableStyles.xml`.
    let part_path = pkg
        .office_document_target()
        .and_then(|pres_path| {
            pkg.rels(&pres_path)
                .get_by_type(REL_TABLE_STYLES)
                .map(|r| opc::resolve_target(&pres_path, &r.target))
        })
        .unwrap_or_else(|| "ppt/tableStyles.xml".to_string());

    match pkg.read_part_string(&part_path) {
        Some(xml) => table::parse_table_styles(&xml),
        None => table::TableStyles::default(),
    }
}

/// Resolve a `schemeClr@val` against a freshly-parsed clrMap+scheme, before
/// its transforms. Used by the background scans. Returns `#rrggbb`.
fn resolve_scheme_hex(theme: &BodyTheme, val: &str) -> Option<String> {
    use ooxml_dml::types::STSchemeColorVal as V;
    let v = match val {
        "bg1" => V::Bg1,
        "tx1" => V::Tx1,
        "bg2" => V::Bg2,
        "tx2" => V::Tx2,
        "dk1" => V::Dk1,
        "lt1" => V::Lt1,
        "dk2" => V::Dk2,
        "lt2" => V::Lt2,
        "accent1" => V::Accent1,
        "accent2" => V::Accent2,
        "accent3" => V::Accent3,
        "accent4" => V::Accent4,
        "accent5" => V::Accent5,
        "accent6" => V::Accent6,
        "hlink" => V::Hlink,
        "folHlink" => V::FolHlink,
        _ => return None,
    };
    text_body::resolve_scheme_color(&v, theme)
}

/// Scan a slide-master `<p:clrMap .../>` (§19.3.1.6) into a `placeholder → slot`
/// map (`bg1/tx1/bg2/tx2/accent1-6/hlink/folHlink` → scheme slot, possibly
/// swapped). Absent/garbled → an empty map (every `bg/tx` then resolves to its
/// own name as a slot, the identity fallback).
fn scan_clr_map(xml: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let Some(start) = xml.find("<p:clrMap") else {
        return map;
    };
    let tag = &xml[start..];
    let end = tag.find('>').map(|e| &tag[..e]).unwrap_or(tag);
    for ph in [
        "bg1", "tx1", "bg2", "tx2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink",
    ] {
        if let Some(slot) = scan_attr_str(end, ph) {
            map.insert(ph.to_string(), slot);
        }
    }
    map
}

/// A part's `cSld/bg/bgPr/solidFill` colour (§19.3.1.2): its colour element,
/// a `schemeClr` through the slide theme, with its transforms applied.
fn scan_bg_solid_fill_with_theme(xml: &str, theme: &BodyTheme) -> Option<String> {
    let bg_start = xml.find("<p:bg>")?;
    let bg_end = xml[bg_start..].find("</p:bg>").map(|e| bg_start + e)?;
    let bg = &xml[bg_start..bg_end];
    let sf_start = bg.find("<a:solidFill>")?;
    let sf = &bg[sf_start..];
    let sf = sf.find("</a:solidFill>").map(|e| &sf[..e]).unwrap_or(sf);
    resolve_scan_color(sf, theme)
}

/// The colour of the first colour element in a scanned chunk of part XML.
/// Declared: a slide background is drawn opaque, so its alpha is dropped.
fn resolve_scan_color(chunk: &str, theme: &BodyTheme) -> Option<String> {
    crate::engine::color::resolve_dml_color_xml(chunk, |val| resolve_scheme_hex(theme, val)).map(|(hex, _alpha)| hex)
}

/// Resolve a slide/layout/master part's `cSld/bg/bgPr` fill to a [`shape::SlideBg`]:
/// a solid fill (srgbClr or theme-resolved schemeClr) wins, else a gradient
/// fill. A blip/pattern bg (or no `p:bg`) returns `None` → white default.
fn scan_bg_fill(xml: &str, theme: &BodyTheme) -> Option<shape::SlideBg> {
    if let Some(hex) = scan_bg_solid_fill_with_theme(xml, theme) {
        return Some(shape::SlideBg::Solid(hex));
    }
    scan_bg_grad_fill(xml, theme)
}

/// Scan a part's `cSld/bg/bgPr/gradFill` (§20.1.8.33) into a gradient bg: every
/// `<a:gs pos="…">` stop (srgbClr or theme-resolved schemeClr, with DML colour
/// transforms) plus the `<a:lin ang="…">` linear angle (60000ths of a degree,
/// clockwise from 3-o'clock — §20.1.8.41). No `a:lin` (or an `a:path` radial)
/// → 45° linear, the top-left → bottom-right approximation (v1). A single
/// resolvable stop degrades to a solid; zero stops → `None`.
fn scan_bg_grad_fill(xml: &str, theme: &BodyTheme) -> Option<shape::SlideBg> {
    let bg_start = xml.find("<p:bg>")?;
    let bg_end = xml[bg_start..].find("</p:bg>").map(|e| bg_start + e)?;
    let bg = &xml[bg_start..bg_end];
    let gf_start = bg.find("<a:gradFill")?;
    let gf = &bg[gf_start..];
    let gf = gf.find("</a:gradFill>").map(|e| &gf[..e]).unwrap_or(gf);

    // Stops: each <a:gs pos="…">…</a:gs> with one child colour element.
    let mut stops: Vec<(f64, String)> = Vec::new();
    let mut rest = gf;
    while let Some(i) = rest.find("<a:gs ") {
        let gs = &rest[i..];
        let gs_end = gs.find("</a:gs>").unwrap_or(gs.len());
        let chunk = &gs[..gs_end];
        if let (Some(pos), Some(hex)) = (
            scan_attr_str(chunk, "pos").and_then(|p| p.parse::<f64>().ok()),
            resolve_scan_color(chunk, theme),
        ) {
            stops.push(((pos / 100_000.0).clamp(0.0, 1.0), hex));
        }
        rest = &gs[gs_end.min(gs.len())..];
    }
    stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    match stops.len() {
        0 => None,
        1 => Some(shape::SlideBg::Solid(stops.remove(0).1)),
        _ => {
            // A PATH gradient (§20.1.8.46): radial at the fillToRect focus.
            // fillToRect l/t/r/b are percent insets (1000ths of a percent) of
            // the rect the gradient converges to; its centre is the focus.
            // Missing attrs default to 0 — so the common corner case
            // l=t=100000 → focus (1.0, 1.0), the bottom-right.
            if let Some(p) = gf.find("<a:path") {
                let path_tag = &gf[p..];
                let inset = |name: &str| -> f64 {
                    path_tag
                        .find("<a:fillToRect")
                        .and_then(|i| scan_attr_str(&path_tag[i..], name))
                        .and_then(|v| v.parse::<f64>().ok())
                        .unwrap_or(0.0)
                        / 100_000.0
                };
                let (l, t, r, b) = (inset("l"), inset("t"), inset("r"), inset("b"));
                let focus = (
                    ((l + (1.0 - r)) / 2.0).clamp(0.0, 1.0),
                    ((t + (1.0 - b)) / 2.0).clamp(0.0, 1.0),
                );
                return Some(shape::SlideBg::Radial { stops, focus });
            }
            // Linear angle; absent → 45° default.
            let angle_deg = gf
                .find("<a:lin")
                .and_then(|i| scan_attr_str(&gf[i..], "ang"))
                .and_then(|a| a.parse::<f64>().ok())
                .map(|a| a / 60_000.0)
                .unwrap_or(45.0);
            Some(shape::SlideBg::Gradient { stops, angle_deg })
        }
    }
}

/// Paint a linear-gradient slide background onto the canvas: a
/// `createLinearGradient` whose axis runs through the page centre at
/// `angle_deg` (DML clockwise-from-3-o'clock — canvas y points down, so
/// `(cos θ, sin θ)` maps directly), spanning the page's projection onto that
/// axis so stop 0/1 land exactly on the page corners/edges. Stops are added in
/// (already sorted) `pos` order.
///
/// The gradient endpoints go to `p.set_linear_gradient` (the canvas backend
/// builds a real `CanvasGradient` via `js_sys::Reflect` — arming web-sys's
/// `CanvasGradient` feature is forbidden by the docx-only identity discipline;
/// the recording backend emits the opcode). Any miss returns `Err` → the caller
/// paints the first stop as a solid.
fn paint_bg_gradient(
    p: &dyn Painter,
    w: f64,
    h: f64,
    stops: &[(f64, String)],
    angle_deg: f64,
    bg: Option<(f64, f64, f64, f64)>,
) -> Result<(), JsValue> {
    // Gradient axis stays FULL-slide (0,0,w,h); only the fill rect is windowed.
    set_linear_gradient_fill_style(p, 0.0, 0.0, w, h, stops, angle_deg)?;
    if let Some((bx, by, bw, bh)) = bg {
        p.fill_rect(bx, by, bw, bh);
    }
    Ok(())
}

/// Paint a PATH-gradient background (§20.1.8.46) as a radial gradient: centre at
/// the `fillToRect` focus (page fractions), inner radius 0, outer radius the
/// distance to the farthest page corner so the last stop lands exactly at that
/// corner. The pure focus/radius math stays here; the endpoints/stops go to
/// `p.set_radial_gradient`.
fn paint_bg_radial(
    p: &dyn Painter,
    w: f64,
    h: f64,
    stops: &[(f64, String)],
    focus: (f64, f64),
    bg: Option<(f64, f64, f64, f64)>,
) -> Result<(), JsValue> {
    let (fx, fy) = (focus.0 * w, focus.1 * h);
    // Farthest corner distance = the radius at which pos=1.0 must land.
    let r = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
        .iter()
        .map(|(cx, cy)| ((cx - fx).powi(2) + (cy - fy).powi(2)).sqrt())
        .fold(0.0_f64, f64::max)
        .max(1.0);
    // Radial focus/radius stay FULL-slide; only the fill rect is windowed.
    p.set_radial_gradient(fx, fy, 0.0, fx, fy, r, stops)?;
    if let Some((bx, by, bw, bh)) = bg {
        p.fill_rect(bx, by, bw, bh);
    }
    Ok(())
}

/// Read an integer attribute `name="…"` out of a single start tag.
fn scan_attr_i64(tag: &str, name: &str) -> Option<i64> {
    scan_attr_str(tag, name)?.parse().ok()
}

