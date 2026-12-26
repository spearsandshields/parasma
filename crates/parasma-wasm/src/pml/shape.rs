//! Slide page model + fixed-position shape layout (PresentationML).
//!
//! A slide IS a print page (§19.3.1.38 `p:sld` → one page sized from the
//! presentation's `p:sldSz`, §19.2.1.39). This module holds the genuinely-new
//! geometry versus Word flow (§17) and the Excel grid (§18): every shape carries
//! its own `a:xfrm` offset/extent (§20.1.7.5–.6 — DrawingML), OR inherits it from
//! the matching slide-layout placeholder when the slide shape omits `a:xfrm`
//! (the fidelity floor, §19.3.1.x placeholder inheritance).
//!
//! Everything here is web-sys-free so the layout is natively unit-testable: the
//! renderer ([`super::PmlRenderer`]) feeds each [`Slide`]
//! through [`build_slide_page`], which produces a [`SlidePage`] draw
//! list; `mod.rs::render_page_clipped` paints that list through `engine::paint`.

#![cfg_attr(not(test), allow(dead_code))]

use std::collections::HashMap;
use std::rc::Rc;

use crate::engine::effect::OuterShadow;
use crate::engine::fonts::FontCache;
use crate::engine::geom::{connector_path, open_path_ends, Insets, PathCmd};
use crate::engine::images::PictureStyle;
use crate::engine::shape::{
    blip_alpha_mod_fix, blip_fill_crop, outer_shadow, preset_geometry, shape_line, LineEnds,
    ShapeFill, ShapeOutline, ShapePaint,
};
use crate::engine::text_body::{
    build_paragraphs_from_inner, faces_of, list_style_from, resolve_scheme_color, text_anchor, text_insets, text_wrap,
    BodyParagraph, BodyRules, BodyTheme, CellTextDefaults, ListStyle, TextStyleChain, VAnchor, WrapMode,
};
use crate::engine::transform::{EmuBox, GroupTransform, Mat, Transform, Xywh};
use crate::engine::units::emu_to_px;

use super::deck::Slide;
use super::table::{build_slide_table, SlideTable, TableStyles};
use super::tree::{Pic, Sp, What};

/// Type-based size FINAL fallback for runs whose `rPr` carries no
/// explicit `sz` AND whose lstStyle→txStyles chain provides none: titles read
/// large, body text mid — an rPr-less run never becomes unreadable.
const TITLE_DEFAULT_PT: f64 = 44.0;
pub(crate) const BODY_DEFAULT_PT: f64 = 18.0;

/// One slide laid out as a print page: page geometry + a positioned
/// shape draw list + a positioned picture draw list (§19.3.1.x
/// `p:pic`); pictures are painted BEFORE the shapes so any shape
/// fill/text sits above the picture (declared: a slide lays its objects over
/// each other in the order of the file, and here each kind has its layer).
#[derive(Debug, Clone)]
pub(crate) struct SlidePage {
    /// Page width in CSS px (from `p:sldSz@cx`, §19.2.1.39, EMU → px).
    pub width: f64,
    /// Page height in CSS px (from `p:sldSz@cy`, §19.2.1.39, EMU → px).
    pub height: f64,
    /// The fill of the background (`p:bgPr`, §19.3.1.2) of the slide, else of its
    /// layout, else of its master. The page is white under it.
    pub bg: Option<ShapeFill>,
    /// The pictures to paint (§19.3.1.x `p:pic`), drawn first (behind shapes).
    pub pictures: Vec<SlidePicture>,
    /// The shapes to paint, those of the slide before those in its groups and those
    /// in its diagrams ([`super::tree::Holder`]).
    pub shapes: Vec<SlideShape>,
    /// The connection shapes to paint (§19.3.1.19 `p:cxnSp`): dashed/solid
    /// connector lines + arrowhead ends. Painted after the shapes (the z-order
    /// floor — true spTree interleaving is a follow-on), since connectors
    /// typically sit visually ON TOP of the shape rows they join.
    pub connectors: Vec<SlideConnector>,
    /// The tables to paint (DML `a:tbl` in a `p:graphicFrame`, §21.1.3). Each is
    /// a fixed-position cell grid; painted after the placeholder shapes (the
    /// z-order floor — true spTree interleaving of the graphicFrame among `p:sp`
    /// is a follow-on, mirroring the picture-before-shapes ordering floor).
    pub tables: Vec<SlideTable>,
    /// The charts to paint (DML chart part referenced from a `p:graphicFrame`,
    /// §19.3.1.16 → §21.2). Each carries the frame box (EMU → px) + the slide-
    /// namespaced chart-XML key the renderer feeds to the SHARED `crate::chart::
    /// render_chart` (the pptx chart part is the SAME `c:chartSpace` schema WML/
    /// SML render, so no PML-specific chart code). Painted with the tables (after
    /// the placeholder shapes — the z-order floor).
    pub charts: Vec<SlideChart>,
}

/// One positioned chart on a slide: the frame box (px) plus the slide-namespaced
/// chart-XML key (`chart::pml::{slideIdx}::{relId}`) the renderer stored the raw
/// chart part bytes under. `mod.rs::render_page_clipped` looks the bytes up and calls
/// `crate::chart::render_chart` at this box (the chart part is the standard DML
/// `c:chartSpace`, format-agnostic — §21.2). A chart whose frame omits a box
/// draws at (0,0)-origin sized 0 → render_chart no-ops on a zero rect.
#[derive(Debug, Clone)]
pub(crate) struct SlideChart {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Slide-namespaced chart-XML key (`chart::pml::{slideIdx}::{relId}`).
    pub chart_key: String,
    /// Where the frame, and the chart in it, lands once it and its groups
    /// turn; a chart never mirrors, so it turns as text does.
    pub transform: Mat,
}

impl SlideChart {
    /// The chart's frame on the slide, before it turns.
    pub(crate) fn frame(&self) -> Xywh {
        (self.x, self.y, self.w, self.h)
    }
}

/// One positioned picture on a slide (`p:pic`, §19.3.1.37). Carries the pixel
/// box (from the picture's `a:xfrm` off/ext, EMU → px) plus the slide-namespaced
/// image key the renderer looks the decoded `ImageBitmap` up under. A picture
/// with no resolvable `a:xfrm` is dropped at build time (no box to draw into).
#[derive(Debug, Clone)]
pub(crate) struct SlidePicture {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Slide-namespaced image key (`pml::{slideIdx}::{relId}`) — matches the key
    /// the renderer stored the picture's media bytes under (rel ids restart per
    /// slide, so the bare rel id would collide across slides).
    pub image_key: String,
    /// Its crop, opacity, outline and transform, `None` for a picture with
    /// none of them.
    pub style: Option<Box<PictureStyle>>,
    /// Where a click on it goes ([`super::links`]).
    pub link: Option<Rc<str>>,
}

impl SlidePicture {
    /// The picture's frame on the slide, before it turns.
    pub(crate) fn frame(&self) -> Xywh {
        (self.x, self.y, self.w, self.h)
    }

    /// How the picture turns on its frame.
    pub(crate) fn transform(&self) -> Transform {
        Transform::of_style(self.style.as_deref())
    }
}

/// One positioned shape on a slide. Carries the pixel box (resolved from the
/// shape's own `a:xfrm`, else the inherited layout-placeholder box, else a
/// `sldSz`-derived default) plus the laid-out text lines. Its paint (fill,
/// outline, geometry, shadow) is drawn behind the text.
#[derive(Debug, Clone)]
pub(crate) struct SlideShape {
    /// Box top-left x in CSS px.
    pub x: f64,
    /// Box top-left y in CSS px.
    pub y: f64,
    /// Box width in CSS px.
    pub w: f64,
    /// Box height in CSS px.
    pub h: f64,
    /// Its geometry, fill, outline and shadow, drawn upright in the frame.
    pub paint: ShapePaint,
    /// Text paragraphs, each a list of styled runs. Empty for fill-only shapes.
    pub paragraphs: Vec<BodyParagraph>,
    /// Vertical anchoring of the text block within the box (`bodyPr@anchor`).
    /// Most slide shapes carry `anchor="ctr"`; the painter offsets the text
    /// stack accordingly (an always-top-anchored stack misplaces captions).
    pub anchor: VAnchor,
    /// Text wrapping (`bodyPr@wrap`, §21.1.2.1.1). `Square` (default) wraps each
    /// paragraph's runs to the inset text-box width; `None` keeps the unwrapped
    /// single-line-per-paragraph layout.
    pub wrap: WrapMode,
    /// How far in from the sides of the box its text stands: its insets
    /// (`bodyPr@lIns/tIns/rIns/bIns`) inside the text rectangle of the outline
    /// ([`ShapePaint::text`]). The wrap width is
    /// `w - insets.left - insets.right`; the text origin is offset by
    /// `(insets.left, insets.top)`.
    pub insets: Insets,
    /// Where the shape, its geometry, fill and outline, lands once it and the
    /// groups holding it turn: drawn upright in its frame, then placed.
    pub transform: Mat,
    /// Where its text, drawn upright in the same frame, lands: with the
    /// shape, never mirrored ([`Transform::text`]).
    pub text_transform: Mat,
    /// Where a click on it goes ([`super::links`]), but for the words in it that have a
    /// link of their own.
    pub link: Option<Rc<str>>,
}

impl SlideShape {
    /// The shape's frame on the slide, before it turns.
    pub(crate) fn frame(&self) -> Xywh {
        (self.x, self.y, self.w, self.h)
    }
}

/// One connection shape on a slide (§19.3.1.19 `p:cxnSp`): a positioned
/// connector line with its outline (colour + width + dash), the shadow it
/// casts and optional arrowhead triangles at each end. The painter strokes
/// [`path`] then fills the
/// head/tail arrowhead paths with the line colour. All geometry is SHAPE-LOCAL
/// px at the connector box (`x`,`y`); the painter translates like a shape,
/// turned about the box's centre by [`transform`](Self::transform).
#[derive(Debug, Clone)]
pub(crate) struct SlideConnector {
    /// Box top-left x/y and size in CSS px (the `a:xfrm` off and ext, EMU →
    /// px). One side is 0 for a straight horizontal or vertical line.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// The box's rotation (`a:xfrm@rot`). Its flips are already in `path`.
    pub transform: Transform,
    /// The connector path (straight diagonal / elbow / curved), shape-local px.
    pub path: Vec<PathCmd>,
    /// The stroke colour + width + dash (same model as a shape outline). A
    /// connector with no resolvable line colour is dropped at build time.
    pub outline: ShapeOutline,
    /// Filled arrowhead triangle at the line START (`a:headEnd`), if any.
    pub head_arrow: Option<Vec<PathCmd>>,
    /// Filled arrowhead triangle at the line END (`a:tailEnd`), if any.
    pub tail_arrow: Option<Vec<PathCmd>>,
    /// The shadow the connector casts (`a:effectLst/a:outerShdw`,
    /// §20.1.8.45), `None` for one that casts none.
    pub shadow: Option<OuterShadow>,
}

/// The placeholder geometry of one slide layout (or slide master — the
/// master hop reuses this shape): a lookup from a placeholder's (type, idx)
/// identity to its box. Slide placeholders that omit `a:xfrm` inherit from here
/// (§19.3.1.x). Keys: `type_idx` is the exact match (e.g. `"body|1"`),
/// `by_type` is the type-only fallback, `by_idx` the idx-only.
///
/// The SAME per-placeholder lookup also carries each placeholder's
/// `txBody/lstStyle` (§21.1.2.4.12) so an `rPr`-less slide run can inherit
/// size/bold/font/bullet/indent from the matching layout placeholder — one
/// self-parse, both facets.
#[derive(Debug, Clone, Default)]
pub(crate) struct LayoutGeom {
    by_type_idx: HashMap<String, EmuBox>,
    by_type: HashMap<String, EmuBox>,
    by_idx: HashMap<u32, EmuBox>,
    lst_by_type_idx: HashMap<String, ListStyle>,
    lst_by_type: HashMap<String, ListStyle>,
    lst_by_idx: HashMap<u32, ListStyle>,
}

impl LayoutGeom {
    /// Resolve an inherited box for a slide placeholder identified by its
    /// (type, idx). Match precedence (§19.7.10 ph matching): exact (type,idx) →
    /// type-only → idx-only. Returns `None` when nothing matches (caller falls
    /// back to a `sldSz`-derived default box so the shape never lands at 0,0).
    pub(crate) fn resolve(&self, ph_type: Option<&str>, ph_idx: Option<u32>) -> Option<EmuBox> {
        if let (Some(t), Some(i)) = (ph_type, ph_idx) {
            if let Some(b) = self.by_type_idx.get(&format!("{t}|{i}")) {
                return Some(*b);
            }
        }
        if let Some(t) = ph_type {
            if let Some(b) = self.by_type.get(t) {
                return Some(*b);
            }
        }
        if let Some(i) = ph_idx {
            if let Some(b) = self.by_idx.get(&i) {
                return Some(*b);
            }
        }
        None
    }

    /// Resolve the inherited `lstStyle` for a placeholder (type, idx) — the
    /// text-property twin of [`Self::resolve`], same §19.7.10 match precedence.
    pub(crate) fn resolve_lst(
        &self,
        ph_type: Option<&str>,
        ph_idx: Option<u32>,
    ) -> Option<&ListStyle> {
        if let (Some(t), Some(i)) = (ph_type, ph_idx) {
            if let Some(l) = self.lst_by_type_idx.get(&format!("{t}|{i}")) {
                return Some(l);
            }
        }
        if let Some(t) = ph_type {
            if let Some(l) = self.lst_by_type.get(t) {
                return Some(l);
            }
        }
        if let Some(i) = ph_idx {
            if let Some(l) = self.lst_by_idx.get(&i) {
                return Some(l);
            }
        }
        None
    }
}

/// Build a [`LayoutGeom`] from a layout's (or master's) spTree shapes:
/// index every placeholder that carries an `a:xfrm` by its (type, idx)
/// identity, AND every placeholder's `txBody/lstStyle` (§21.1.2.4.12) by
/// the same keys. A placeholder without an `a:xfrm` still contributes its
/// `lstStyle` (text properties inherit independently of geometry).
pub(super) fn layout_placeholder_geom<'a>(places: impl Iterator<Item = &'a Sp>) -> LayoutGeom {
    let mut geom = LayoutGeom::default();
    for sp in places {
        let (ph_type, ph_idx) = (sp.kind(), sp.idx());
        if let Some(b) = sp.own {
            if let Some(t) = ph_type {
                geom.by_type.entry(t.to_string()).or_insert(b);
                if let Some(i) = ph_idx {
                    geom.by_type_idx.insert(format!("{t}|{i}"), b);
                }
            }
            if let Some(i) = ph_idx {
                geom.by_idx.entry(i).or_insert(b);
            }
        }
        let list = sp.body.as_ref().and_then(|body| body.list.as_ref());
        if let Some(ls) = list.map(|own| list_style_from(own, None)) {
            if let Some(t) = ph_type {
                geom.lst_by_type.entry(t.to_string()).or_insert_with(|| ls.clone());
                if let Some(i) = ph_idx {
                    geom.lst_by_type_idx.insert(format!("{t}|{i}"), ls.clone());
                }
            }
            if let Some(i) = ph_idx {
                geom.lst_by_idx.entry(i).or_insert(ls);
            }
        }
    }
    geom
}

// ─── The lstStyle → txStyles text-property inheritance chain ─────────────────

/// The slide master's `<p:txStyles>` (§19.3.1.52): the per-role default list
/// styles rPr-less placeholder text inherits when neither the shape's own
/// `lstStyle` nor the layout placeholder's provides a value.
#[derive(Debug, Clone, Default)]
pub(crate) struct MasterTextStyles {
    /// `titleStyle` (§19.3.1.49) — title-family placeholders.
    pub title: Option<ListStyle>,
    /// `bodyStyle` (§19.3.1.5) — the body/content family.
    pub body: Option<ListStyle>,
    /// `otherStyle` (§19.3.1.35) — the remaining placeholder text (dt/ftr/…).
    pub other: Option<ListStyle>,
}

impl MasterTextStyles {
    /// The master style layer for a shape: title-family → `titleStyle`;
    /// body/content placeholders (body, subTitle, obj, or an untyped
    /// content ph) → `bodyStyle`; every OTHER placeholder type (dt/ftr/
    /// sldNum/…) → `otherStyle`. Non-placeholder shapes take NO master layer
    /// (their defaults come from the presentation `defaultTextStyle`, out of
    /// scope — the type-based fallback covers them).
    fn for_placeholder(&self, ph_type: Option<&str>) -> Option<&ListStyle> {
        if is_title_ph(ph_type) {
            return self.title.as_ref();
        }
        match ph_type {
            None | Some("body") | Some("subTitle") | Some("obj") => self.body.as_ref(),
            _ => self.other.as_ref(),
        }
    }
}

/// Build the [`TextStyleChain`] for a slide shape: own `lstStyle` (strongest)
/// → layout placeholder `lstStyle` (§19.7.10 match) → master `txStyles` role
/// style (§19.3.1.52). Non-placeholder shapes carry only their own `lstStyle`.
fn resolve_text_chain(sp: &Sp, slide: &Slide) -> TextStyleChain {
    let mut layers = Vec::new();
    if let Some(own) = sp.body.as_ref().and_then(|body| body.list.as_ref()) {
        layers.push(list_style_from(own, None));
    }
    if sp.ph.is_some() {
        if let Some(l) = slide.layout.places.resolve_lst(sp.kind(), sp.idx()) {
            layers.push(l.clone());
        }
        if let Some(m) = slide.layout.master.text.for_placeholder(sp.kind()) {
            layers.push(m.clone());
        }
    }
    TextStyleChain { layers }
}

/// Resolve a slide placeholder's box against the MASTER geometry (the
/// third §19.7.10 tier, after the layout). The master's placeholders use the
/// base type names (`title`, `body`), so the slide's specialised types alias
/// onto them when the direct match misses: `ctrTitle → title`,
/// `subTitle → body` (§19.7.10 — the master allows only the base set).
pub(crate) fn resolve_master_ph(
    master: &LayoutGeom,
    ph_type: Option<&str>,
    ph_idx: Option<u32>,
) -> Option<EmuBox> {
    if let Some(b) = master.resolve(ph_type, ph_idx) {
        return Some(b);
    }
    let alias = match ph_type {
        Some("ctrTitle") => Some("title"),
        Some("subTitle") => Some("body"),
        _ => None,
    }?;
    master.resolve(Some(alias), ph_idx)
}

/// True when a placeholder type renders title-sized text (drives the default
/// font size and the default-box position when no layout geometry resolves).
fn is_title_ph(ph_type: Option<&str>) -> bool {
    matches!(ph_type, Some("title") | Some("ctrTitle"))
}

/// A `sldSz`-derived default box for a placeholder that resolved to NO layout
/// geometry — so nothing collapses to (0,0). Titles get a band near the top;
/// everything else a body band below it. Insets ~7% horizontally (a common
/// PowerPoint content margin). EMU in, EMU out.
fn default_ph_box(ph_type: Option<&str>, sld_cx: i64, sld_cy: i64) -> EmuBox {
    let inset_x = sld_cx / 14; // ~7%
    let ext_cx = sld_cx - 2 * inset_x;
    if is_title_ph(ph_type) {
        EmuBox {
            off_x: inset_x,
            off_y: sld_cy / 15,
            ext_cx,
            ext_cy: sld_cy / 6,
        }
    } else {
        EmuBox {
            off_x: inset_x,
            off_y: sld_cy / 4,
            ext_cx,
            ext_cy: sld_cy * 2 / 3,
        }
    }
}

/// The style of a slide picture (`p:pic`, §19.3.1.37): the crop and opacity
/// of its fill (`p:blipFill`, §19.3.1.4: `a:srcRect`, `a:stretch/a:fillRect`
/// and the `a:alphaModFix` effects of its `a:blip`), and what its shape
/// properties (`p:spPr`, §19.3.1.44) give it through the slide theme, read
/// by [`crate::engine::shape::picture_style`]; the fill as a shape's picture
/// fill is read ([`blip_fill_crop`], [`blip_alpha_mod_fix`]).
///
/// Deviations, declared: a picture's style reference (`p:style`) is not
/// read, so a theme line or a theme effect alone draws nothing. A tiled fill
/// (`a:tile`) is drawn stretched.
fn picture_style(pic: &Pic, theme: &BodyTheme) -> Option<Box<PictureStyle>> {
    let fill = &pic.fill;
    let turn = Transform::of_xfrm(pic.sp_pr.transform.as_deref());
    crate::engine::shape::picture_style(Some(&pic.sp_pr), turn, blip_fill_crop(fill), blip_alpha_mod_fix(fill), &|v| resolve_scheme_color(v, theme))
}

/// Where a slide shape (`p:sp`, §19.3.1.43) drawn upright in `frame` lands,
/// and where its text does: turned by its own `a:xfrm` (§20.1.7.6) about the
/// frame's centre, then by the groups holding it (`group`,
/// [`GroupTransform::turn`]). Its text goes where the shape puts the frame's
/// centre and turns by the rule of [`Transform::text`] read off the whole
/// composed turn, further by its body (`bodyPr@rot` and `@upright`,
/// §21.1.2.1.1).
fn shape_turn(sp: &Sp, group: Mat, frame: Xywh) -> (Mat, Mat) {
    let turn = group.compose(&Transform::of_xfrm(sp.props.typed.transform.as_deref()).matrix(frame));
    let body = sp.body.as_ref().map(|body| &body.pr);
    let text = turn.orientation().text(body.and_then(|b| b.rot).map(i64::from), body.and_then(|b| b.upright).unwrap_or(false));
    (turn, group.carry(frame, text))
}

/// Where a chart's frame (`p:graphicFrame`, §19.3.1.21) lands: turned by its
/// own rotation about its centre, then by the groups holding it. A chart
/// never mirrors, so it goes where its groups put the frame's centre and
/// turns by the rule its text would, [`Transform::text`], read off the whole
/// composed turn.
///
/// Deviations, declared: a flipped group mirrors where its chart goes but not
/// the chart, which a vertical flip turns half round; not measured. A frame's
/// own flips are not read, so neither mirrors its chart nor, as a vertical flip
/// turns text, turns it half round.
fn chart_turn(frame: Xywh, group: Mat, own: Transform) -> Mat {
    let own = Transform { rot: own.rot, ..Transform::default() };
    let turn = group.compose(&own.matrix(frame)).orientation().text(None, false);
    group.carry(frame, turn)
}

/// The key of the picture `rel_id` of `part`, which tells the relationships of one part
/// from those of another: ids begin anew in each (each slide's `.rels` numbers from rId1).
pub(crate) fn image_key(part: &str, rel_id: &str) -> String {
    format!("pml::{part}::{rel_id}")
}

/// The slide-namespaced chart-XML key for a chart's `c:chart@r:id`. Mirrors the
/// `chart::{relId}` namespacing WML uses (lib.rs), extended with the slide index
/// because PML rel ids restart per slide. The renderer stores the raw chart part
/// bytes under this key in the Viewer's shared `chart_xml` map.
pub(crate) fn chart_key(slide_idx: usize, rel_id: &str) -> String {
    format!("{CHART}{slide_idx}::{rel_id}")
}

const CHART: &str = "chart::pml::";

/// The slide that the chart `key` is on, from 0.
pub(crate) fn slide_of_chart(key: &str) -> Option<usize> {
    key.strip_prefix(CHART)?.split_once("::")?.0.parse().ok()
}

/// Lay out one slide into a [`SlidePage`] of `size` (`p:sldSz`, EMU): each object in its box,
/// px, and the text of a shape through `engine::fonts`.
pub(super) fn build_slide_page(slide: &Slide, size: (i64, i64), table_styles: &TableStyles, font_cache: &FontCache) -> SlidePage {
    let theme = &*slide.theme;
    let mut page = SlidePage {
        width: emu_to_px(size.0),
        height: emu_to_px(size.1),
        bg: slide.bg.clone(),
        pictures: Vec::new(),
        shapes: Vec::new(),
        connectors: Vec::new(),
        tables: Vec::new(),
        charts: Vec::new(),
    };
    for item in &slide.items {
        match &item.what {
            What::Shape(sp) => page.shapes.extend(build_shape(sp, item.group, slide, size, font_cache)),
            What::Line(line) => page.connectors.extend(build_slide_connector(line, theme)),
            What::Picture(pic) => {
                let (x, y, w, h) = px_box(pic.own);
                page.pictures.push(SlidePicture { x, y, w, h, image_key: pic.key.clone(), style: picture_style(pic, theme), link: pic.link.clone() });
            }
            What::Table(table, at) => page.tables.push(build_slide_table(table, (at.off_x, at.off_y), table_styles, theme, font_cache)),
            What::Chart(key, at, turn) => {
                let frame = px_box(item.group.apply_box(at.off_x, at.off_y, at.ext_cx, at.ext_cy));
                let (x, y, w, h) = frame;
                page.charts.push(SlideChart { x, y, w, h, chart_key: key.clone(), transform: chart_turn(frame, item.group.turn, *turn) });
            }
        }
    }
    page
}

fn px_box(b: EmuBox) -> Xywh {
    (emu_to_px(b.off_x), emu_to_px(b.off_y), emu_to_px(b.ext_cx), emu_to_px(b.ext_cy))
}

/// Hands `add` the name of each face that the texts of `slide` ask for.
pub(super) fn faces(slide: &Slide, add: &mut dyn FnMut(String)) {
    let rules = BodyRules::default();
    for item in &slide.items {
        match &item.what {
            What::Shape(sp) => {
                if let Some(body) = &sp.body {
                    faces_of(&body.p, &rules, &resolve_text_chain(sp, slide), &slide.theme, &mut *add);
                }
            }
            What::Table(table, _) => {
                for text in table.tr.iter().flat_map(|row| &row.tc).filter_map(|cell| cell.tx_body.as_deref()) {
                    faces_of(&text.p, &rules, &TextStyleChain::default(), &slide.theme, &mut *add);
                }
            }
            _ => {}
        }
    }
}

/// The shape `sp` that its groups put where `group` says, `None` if it draws nothing.
fn build_shape(sp: &Sp, group: GroupTransform, slide: &Slide, (sld_cx, sld_cy): (i64, i64), font_cache: &FontCache) -> Option<SlideShape> {
    // Its own box; else that of the layout's placeholder; else that of the master's
    // (§19.7.10), which the layout can leave out; else one by the size of the slide, so that
    // it never lands at (0,0).
    let bx = match sp.own {
        Some(b) => group.apply_box(b.off_x, b.off_y, b.ext_cx, b.ext_cy),
        None => (slide.layout.places.resolve(sp.kind(), sp.idx()))
            .or_else(|| resolve_master_ph(&slide.layout.master.places, sp.kind(), sp.idx()))
            .unwrap_or_else(|| default_ph_box(sp.kind(), sld_cx, sld_cy)),
    };
    let paragraphs = build_paragraphs(sp, slide, font_cache);
    let frame = px_box(bx);
    let (x, y, w, h) = frame;
    // The shadow turns with the shape's own `a:xfrm`; a group's turn of it
    // is not read (see `OuterShadow::of`).
    //
    // Deviation, declared: a deck's format scheme (`a:fmtScheme`,
    // §20.1.4.1.14) is not read, so a shape or connector styled by its
    // theme draws `ShapePaint`'s approximations: a solid fill, Office
    // 2013's line widths, and no shadow.
    let own_turn = Transform::of_xfrm(sp.props.typed.transform.as_deref());
    let paint = ShapePaint::of(&sp.props, sp.style.as_ref(), None, (w, h), own_turn, &|v| resolve_scheme_color(v, &slide.theme));
    // Skip shapes contributing nothing: no text, no fill, no outline, AND
    // neither a geometry nor a `<p:style>` ref (a style-matrix shape always
    // renders, and a geometry-only shape is kept so a later fill source
    // can't silently vanish it). A shadow alone draws nothing: it is cast
    // by the fill or the outline.
    if paragraphs.is_empty() && paint.fill.is_none() && paint.outline.is_none() && paint.geometry.is_none() && sp.style.is_none() {
        return None;
    }
    let (transform, text_transform) = shape_turn(sp, group.turn, frame);
    let body = sp.body.as_ref().map(|body| &body.pr);
    let room = paint.text.for_text(&transform, &text_transform, false);
    Some(SlideShape {
        x,
        y,
        w,
        h,
        paint,
        paragraphs,
        anchor: text_anchor(body),
        wrap: text_wrap(body),
        insets: text_insets(body).inside(room, w),
        transform,
        text_transform,
        link: sp.link.clone(),
    })
}

/// Build one [`SlideConnector`] from a parsed `p:cxnSp` (§19.3.1.19). Reads
/// the connector's `a:xfrm` box (off/ext/rot/flipH/flipV), its `prstGeom` preset
/// (`line`/`straightConnector1`/`bentConnector*`/`curvedConnector*`), its `a:ln`
/// outline (colour → its own line fill → `<p:style>` lnRef, width, dash), the
/// shadow its `a:effectLst` casts, and
/// its `a:headEnd`/`a:tailEnd` arrowheads. Returns `None` when no line colour
/// resolves (nothing to stroke) or the box has zero extent (no segment).
fn build_slide_connector(c: &Sp, theme: &BodyTheme) -> Option<SlideConnector> {
    let spr = &c.props.typed;
    let (x, y, w_px, h_px) = px_box(c.own?);
    // A zero-area box is still a valid connector IF one axis is non-zero (a
    // horizontal/vertical line has cy=0 / cx=0). Reject only the truly empty.
    if w_px <= 0.0 && h_px <= 0.0 {
        return None;
    }

    // The flips go into the path, which swaps its ends and so its arrowheads;
    // the rotation then turns the flipped path about the box's centre, as
    // PowerPoint writes a vertical connector: a flat box turned a quarter.
    let Transform { rot, flip_h, flip_v } = Transform::of_xfrm(spr.transform.as_deref());

    let (preset, adjs) = preset_geometry(spr).unwrap_or_else(|| ("line".to_string(), Vec::new()));
    let path = connector_path(&preset, &adjs, (w_px, h_px), (flip_h, flip_v));

    // No line → no connector (a connector is its line).
    let scheme = |v: &ooxml_dml::types::STSchemeColorVal| resolve_scheme_color(v, theme);
    let line = shape_line(spr, c.style.as_ref(), None, &scheme)?;
    let LineEnds { head: head_arrow, tail: tail_arrow } = open_path_ends(&path).map(|at| line.ends(at)).unwrap_or_default();

    Some(SlideConnector {
        x,
        y,
        w: w_px,
        h: h_px,
        transform: Transform { rot, ..Transform::default() },
        path,
        outline: line.outline,
        head_arrow,
        tail_arrow,
        shadow: spr.effect_properties.as_deref().and_then(|e| outer_shadow(e, &scheme, Transform { rot, ..Transform::default() })),
    })
}

/// Build the styled paragraph list for a shape's text body. Each `a:p` becomes
/// one [`BodyParagraph`]; each `a:r` one [`BodyRun`]. An `rPr`-less run's
/// size/bold/font now resolve through the inheritance chain (own `lstStyle` → layout
/// placeholder `lstStyle` → master `txStyles`, per the paragraph's `pPr@lvl`);
/// the type-based size default remains the FINAL fallback so an rPr-less run
/// never becomes unreadable.
fn build_paragraphs(sp: &Sp, slide: &Slide, font_cache: &FontCache) -> Vec<BodyParagraph> {
    let Some(body) = &sp.body else { return Vec::new() };
    let default_pt = if is_title_ph(sp.kind()) {
        TITLE_DEFAULT_PT
    } else {
        BODY_DEFAULT_PT
    };
    // A body-placeholder paragraph whose CHAIN provides no bullet keeps the
    // flat '•' default (the final fallback). Title placeholders never take the
    // default bullet.
    let bullets = is_body_placeholder(sp.kind(), sp.ph.is_some());
    let rules = BodyRules { default_pt, bullets, ..Default::default() };
    build_paragraphs_from_inner(&body.p, &rules, &resolve_text_chain(sp, slide), &slide.theme, font_cache)
}

/// True when a shape is a placeholder whose paragraphs default to a bullet: a
/// body / subTitle / object / generic-content placeholder (NOT a title /
/// ctrTitle, which is never bulleted). A placeholder with no `ph@type` is a
/// generic content body in the default layout, so it bullets too. Non-
/// placeholder shapes (free text boxes, rects) do NOT get a default bullet —
/// only their explicit `buChar` (matching the existing behaviour).
fn is_body_placeholder(ph_type: Option<&str>, is_ph: bool) -> bool {
    if !is_ph {
        return false;
    }
    !matches!(ph_type, Some("title") | Some("ctrTitle"))
}

/// Build the styled paragraph list from a slice of `a:p` paragraphs (the shared
/// core of [`build_paragraphs`]). Reused by the table painter ([`super::table`])
/// over a cell's `txBody` paragraphs — a table cell's text is the SAME DML
/// `TextBody`, so the full slide text painter (runs, sizes, bold/italic, colour,
/// alignment, char bullets) applies unchanged. `default_pt` is the size a run
/// with no explicit `rPr/sz` takes (body-tier for cells).
///
/// Table styles (§21.1.3): a run with NO explicit `rPr` colour / bold inherits
/// the resolved table-style cell `defaults` (`tcTxStyle` colour + `b="on"`)
/// instead of the bare `DEFAULT_RUN_COLOR`/non-bold. An EXPLICIT run colour/bold
/// still wins (the override precedence — explicit cell text keeps its own
/// styling). `defaults` is `None` for an unstyled table.
pub(crate) fn build_paragraphs_from_styled(
    paragraphs: &[ooxml_dml::types::TextParagraph],
    default_pt: f64,
    defaults: Option<&CellTextDefaults>,
    theme: &BodyTheme,
    font_cache: &FontCache,
) -> Vec<BodyParagraph> {
    // Table cells have no placeholder chain (§21.1.3 cell text inherits from
    // table styles, threaded via `defaults`), so theirs is empty.
    let rules = BodyRules { default_pt, cell: defaults, ..Default::default() };
    build_paragraphs_from_inner(paragraphs, &rules, &TextStyleChain::default(), theme, font_cache)
}

/// The CSS colour a line's fill draws it in, through the slide theme (see
/// [`crate::engine::shape::line_fill_css`]).
pub(crate) fn line_fill_hex(
    fill: Option<&ooxml_dml::types::EGLineFillProperties>,
    theme: &BodyTheme,
) -> Option<String> {
    crate::engine::shape::line_fill_css(fill, &|v| resolve_scheme_color(v, theme))
}

#[cfg(test)]
mod geom_tests {
    use super::*;

    #[test]
    fn resolve_prefers_exact_type_idx() {
        let mut g = LayoutGeom::default();
        let exact = EmuBox { off_x: 1, off_y: 2, ext_cx: 3, ext_cy: 4 };
        let type_only = EmuBox { off_x: 9, off_y: 9, ext_cx: 9, ext_cy: 9 };
        g.by_type_idx.insert("body|1".into(), exact);
        g.by_type.insert("body".into(), type_only);
        let got = g.resolve(Some("body"), Some(1)).unwrap();
        assert_eq!((got.off_x, got.off_y), (1, 2));
    }

    #[test]
    fn resolve_falls_back_to_type_then_idx() {
        let mut g = LayoutGeom::default();
        let t = EmuBox { off_x: 5, off_y: 6, ext_cx: 7, ext_cy: 8 };
        let i = EmuBox { off_x: 50, off_y: 60, ext_cx: 70, ext_cy: 80 };
        g.by_type.insert("title".into(), t);
        g.by_idx.insert(2, i);
        // type matches even when idx differs
        assert_eq!(g.resolve(Some("title"), Some(99)).unwrap().off_x, 5);
        // idx-only fallback when type absent from map
        assert_eq!(g.resolve(Some("missing"), Some(2)).unwrap().off_x, 50);
        // nothing matches
        assert!(g.resolve(Some("missing"), Some(7)).is_none());
    }

    #[test]
    fn default_box_titles_sit_above_body() {
        let title = default_ph_box(Some("ctrTitle"), 9_144_000, 6_858_000);
        let body = default_ph_box(Some("body"), 9_144_000, 6_858_000);
        assert!(title.off_y < body.off_y, "title band must be above body band");
        assert!(title.off_x > 0 && body.off_x > 0, "both inset from the left edge");
    }

    #[test]
    fn master_ph_resolution_aliases_ctr_title_to_title() {
        // §19.7.10: the master carries only the BASE placeholder types, so a
        // slide ctrTitle/subTitle hops onto the master title/body entry.
        let mut m = LayoutGeom::default();
        let t = EmuBox { off_x: 1, off_y: 2, ext_cx: 3, ext_cy: 4 };
        let b = EmuBox { off_x: 5, off_y: 6, ext_cx: 7, ext_cy: 8 };
        m.by_type.insert("title".into(), t);
        m.by_type.insert("body".into(), b);
        assert_eq!(resolve_master_ph(&m, Some("ctrTitle"), None).unwrap().off_x, 1);
        assert_eq!(resolve_master_ph(&m, Some("subTitle"), None).unwrap().off_x, 5);
        // A direct type match still wins without aliasing.
        assert_eq!(resolve_master_ph(&m, Some("title"), None).unwrap().off_x, 1);
        assert!(resolve_master_ph(&m, Some("pic"), None).is_none());
    }
}
