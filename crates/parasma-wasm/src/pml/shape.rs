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
//! through [`build_slide_page`], which produces a [`SlidePage`], and paints the
//! objects of that in their order.

#![cfg_attr(not(test), allow(dead_code))]

use std::rc::Rc;

use ooxml_dml::types::{BlipFillProperties, CTShapeProperties, CTTextBodyProperties, STTextVerticalType};

use crate::engine::effect::OuterShadow;
use crate::engine::fonts::FontCache;
use crate::engine::geom::{connector_path, open_path_ends, Insets, PathCmd};
use crate::engine::images::PictureStyle;
use crate::engine::shape::{
    blip_alpha_mod_fix, blip_fill_crop, preset_geometry, shape_line, shape_shadow, LineEnds,
    ShapeFill, ShapeOutline, ShapePaint,
};
use crate::engine::text_body::{
    faces_of, read_paragraphs, resolve_scheme_color, text_anchor, text_insets, text_quarter, text_wrap, BodyParagraph, BodyTheme,
};
use crate::engine::text_lines::{lay, Room};
use crate::engine::transform::{EmuBox, GroupTransform, Mat, Transform, Xywh};
use crate::engine::units::{emu_to_px, EMU_PER_PX};

use super::deck::Slide;
use super::inherit::{of_cell, rules, Under, EM_LINE};
use super::table::{build_slide_table, SlideTable, TableStyles};
use super::tree::{Item, Pic, Sp, What};

/// One slide laid out as a print page.
#[derive(Debug, Clone)]
pub(crate) struct SlidePage {
    /// Page width in CSS px (from `p:sldSz@cx`, §19.2.1.39, EMU → px).
    pub width: f64,
    /// Page height in CSS px (from `p:sldSz@cy`, §19.2.1.39, EMU → px).
    pub height: f64,
    /// The fill of the background (`p:bg`, §19.3.1.1) of the slide, else of its
    /// layout, else of its master. The page is white under it.
    pub bg: Option<ShapeFill>,
    /// What the slide shows, each over those before it. What a click hits, what is selected
    /// and what a search finds goes by the same order.
    pub objects: Vec<SlideObject>,
}

/// An object of a slide, in its place.
#[derive(Debug, Clone)]
pub(crate) enum SlideObject {
    Shape(Box<SlideShape>),
    Picture(Box<SlidePicture>),
    Line(Box<SlideConnector>),
    Table(SlideTable),
    Chart(Box<SlideChart>),
}

/// The objects of one kind, for tests that look at no others.
#[cfg(test)]
macro_rules! of_kind {
    ($($name:ident: $kind:ident $of:ty)*) => {
        impl SlidePage {
            $(pub(crate) fn $name(&self) -> Vec<&$of> {
                self.objects.iter().filter_map(|object| match object { SlideObject::$kind(it) => Some::<&$of>(it), _ => None }).collect()
            })*
        }
    };
}
#[cfg(test)]
of_kind!(shapes: Shape SlideShape  pictures: Picture SlidePicture  connectors: Line SlideConnector  tables: Table SlideTable  charts: Chart SlideChart);

/// One positioned chart on a slide: the frame box (px) plus the slide-namespaced
/// chart-XML key ([`chart_key`]) the renderer stored the raw
/// chart part bytes under. The paint looks the bytes up and calls
/// `crate::chart::render_chart` at this box (the chart part is the standard DML
/// `c:chartSpace`, format-agnostic — §21.2). A chart whose frame omits a box
/// draws at (0,0)-origin sized 0 → render_chart no-ops on a zero rect.
#[derive(Debug, Clone)]
pub(crate) struct SlideChart {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Its part among those of the deck ([`chart_key`]).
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

/// One positioned picture on a slide (`p:pic`, §19.3.1.37), or one that stands for an
/// embedded object. Carries the pixel box that it is drawn in before it turns, plus the
/// slide-namespaced image key the renderer looks the decoded `ImageBitmap` up under. A
/// picture with no resolvable `a:xfrm` is dropped at build time (no box to draw into).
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
    /// Where its text is laid, upright, and what the lines of that cover.
    pub room: Room,
    pub covers: Xywh,
    /// Where the shape, its geometry, fill and outline, lands once it and the
    /// groups holding it turn: drawn upright in its frame, then placed.
    pub transform: Mat,
    /// Where its text, drawn upright, lands: with the shape, never mirrored
    /// ([`Transform::text`]), and on its end where the text says so.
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
/// turned about the box's centre by [`transform`](Self::transform), which is that of the
/// connector and of the groups holding it.
#[derive(Debug, Clone)]
pub(crate) struct SlideConnector {
    /// Box top-left x/y and size in CSS px (the `a:xfrm` off and ext, EMU →
    /// px). One side is 0 for a straight horizontal or vertical line.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// How the box turns. How it is mirrored is already in `path`.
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

/// A `sldSz`-derived default box for a placeholder that resolved to NO layout
/// geometry — so nothing collapses to (0,0). Titles get a band near the top;
/// everything else a body band below it. Insets ~7% horizontally (a common
/// PowerPoint content margin). EMU in, EMU out.
fn default_ph_box(is_title: bool, (sld_cx, sld_cy): (i64, i64)) -> EmuBox {
    let inset_x = sld_cx / 14; // ~7%
    let ext_cx = sld_cx - 2 * inset_x;
    if is_title {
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
/// It turns by `turn`.
///
/// Deviations, declared: a picture's style reference (`p:style`) is not
/// read, so a theme line or a theme effect alone draws nothing. A tiled fill
/// (`a:tile`) is drawn stretched.
fn picture_style(fill: &BlipFillProperties, sp_pr: &CTShapeProperties, turn: Transform, theme: &BodyTheme) -> Option<Box<PictureStyle>> {
    crate::engine::shape::picture_style(Some(sp_pr), turn, blip_fill_crop(fill), blip_alpha_mod_fix(fill), &|v| resolve_scheme_color(v, theme))
}

/// Where a slide shape (`p:sp`, §19.3.1.43) drawn upright in `frame` lands,
/// and where its text does: turned by its `a:xfrm` (`own`, §20.1.7.6) about the
/// frame's centre, then by the groups holding it (`group`,
/// [`GroupTransform::turn`]). Its text goes where the shape puts the frame's
/// centre and turns by the rule of [`Transform::text`] read off the whole
/// composed turn, further by its body (`bodyPr@rot` and `@upright`,
/// §21.1.2.1.1).
fn shape_turn(own: Transform, body: &CTTextBodyProperties, group: Mat, frame: Xywh) -> (Mat, Mat) {
    let turn = group.compose(&own.matrix(frame));
    let text = turn.orientation().text(body.rot.map(i64::from), body.upright.unwrap_or(false));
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

/// The key of the chart `rel_id` (`c:chart@r:id`) of `part`, the same way, in the Viewer's
/// shared `chart_xml` map. The part is the number of its slide, from 0.
pub(crate) fn chart_key(part: &str, rel_id: &str) -> String {
    format!("{CHART}{part}::{rel_id}")
}

const CHART: &str = "chart::pml::";

/// The slide that the chart `key` is on, from 0.
pub(crate) fn slide_of_chart(key: &str) -> Option<usize> {
    key.strip_prefix(CHART)?.split_once("::")?.0.parse().ok()
}

/// Lay out one slide into a [`SlidePage`] of `size` (`p:sldSz`, EMU): each object in its box,
/// px, and the text of a shape through `engine::fonts`.
pub(super) fn build_slide_page(slide: &Slide, size: (i64, i64), table_styles: &TableStyles, font_cache: &FontCache) -> SlidePage {
    SlidePage {
        width: emu_to_px(size.0),
        height: emu_to_px(size.1),
        bg: slide.bg.clone(),
        objects: slide.items.iter().filter_map(|item| build_object(item, slide, size, table_styles, font_cache)).collect(),
    }
}

/// The object `item` in its place, `None` if it draws nothing.
///
/// Declared: a group that turns takes a table with it but does not turn it, and one that
/// scales leaves its rows and columns as they are. PowerPoint puts no table in a group.
pub(super) fn build_object(item: &Item, slide: &Slide, size: (i64, i64), table_styles: &TableStyles, font_cache: &FontCache) -> Option<SlideObject> {
    let group = item.group;
    Some(match &item.what {
        What::Shape(sp) => SlideObject::Shape(Box::new(build_shape(sp, group, slide, size, font_cache)?)),
        What::Line(line) => SlideObject::Line(Box::new(build_slide_connector(line, group, slide)?)),
        What::Picture(pic) => SlideObject::Picture(Box::new(build_picture(pic, group, slide)?)),
        What::Table(table, at) => {
            let ((x, y, _, _), _) = group.place(*at, Transform::default());
            let corner = [x, y].map(|px| (px * EMU_PER_PX).round() as i64);
            SlideObject::Table(build_slide_table(table, corner.into(), table_styles, slide, font_cache))
        }
        What::Chart(key, at, turn) => {
            let frame = px_box(group.apply_box(at.off_x, at.off_y, at.ext_cx, at.ext_cy));
            let (x, y, w, h) = frame;
            SlideObject::Chart(Box::new(SlideChart { x, y, w, h, chart_key: key.clone(), transform: chart_turn(frame, group.turn, *turn) }))
        }
    })
}

fn px_box(b: EmuBox) -> Xywh {
    (emu_to_px(b.off_x), emu_to_px(b.off_y), emu_to_px(b.ext_cx), emu_to_px(b.ext_cy))
}

/// Hands `add` the name of each face that the texts of `items`, which are on `slide`, ask for.
pub(super) fn faces(items: &[Item], slide: &Slide, add: &mut dyn FnMut(String)) {
    for item in items {
        match &item.what {
            What::Shape(sp) => {
                if let Some(body) = &sp.body {
                    faces_of(&body.p, &rules(None, slide), &Under::of(sp.ph.as_ref(), &slide.layout).text(sp, slide), &slide.theme, &mut *add);
                }
            }
            What::Table(table, _) => {
                for text in table.tr.iter().flat_map(|row| &row.tc).filter_map(|cell| cell.tx_body.as_deref()) {
                    faces_of(&text.p, &rules(None, slide), &of_cell(text, slide), &slide.theme, &mut *add);
                }
            }
            _ => {}
        }
    }
}

/// The picture `pic` that its groups put where `group` says, `None` for one that has a place
/// neither itself nor from its layout.
fn build_picture(pic: &Pic, group: GroupTransform, slide: &Slide) -> Option<SlidePicture> {
    let (own, props) = Under::of(pic.ph.as_ref(), &slide.layout).dress(pic.own, &pic.props);
    let ((x, y, w, h), turn) = group.place(own?, Transform::of_xfrm(props.typed.transform.as_deref()));
    let style = picture_style(&pic.fill, &props.typed, turn, &slide.theme);
    Some(SlidePicture { x, y, w, h, image_key: pic.key.clone(), style, link: pic.link.clone() })
}

/// The shape `sp` that its groups put where `group` says, `None` if it draws nothing.
fn build_shape(sp: &Sp, group: GroupTransform, slide: &Slide, size: (i64, i64), font_cache: &FontCache) -> Option<SlideShape> {
    let under = Under::of(sp.ph.as_ref(), &slide.layout);
    let (own, props) = under.dress(sp.own, &sp.props);
    let (style, body) = (under.style(sp), under.body(sp));
    // A placeholder that nothing gives a place has one by the size of the slide, so that it
    // never lands at (0,0). Its group places only a box of its own.
    let bx = match (sp.own, own) {
        (Some(b), _) => group.apply_box(b.off_x, b.off_y, b.ext_cx, b.ext_cy),
        (None, Some(b)) => b,
        (None, None) => default_ph_box(sp.ph.as_ref().is_some_and(|ph| matches!(ph.kind(), "title" | "ctrTitle")), size),
    };
    let paragraphs = match &sp.body {
        Some(text) => read_paragraphs(&text.p, &rules(Some(&body), slide), &under.text(sp, slide), &slide.theme, font_cache),
        None => Vec::new(),
    };
    let frame = px_box(bx);
    let (x, y, w, h) = frame;
    // The shadow turns with the shape's own `a:xfrm`; a group's turn of it
    // is not read (see `OuterShadow::of`).
    let own_turn = Transform::of_xfrm(props.typed.transform.as_deref());
    let paint = ShapePaint::of(&props, style, slide.layout.master.format.as_deref(), (w, h), own_turn, &|v| resolve_scheme_color(v, &slide.theme));
    // Skip shapes contributing nothing: no text, no fill, no outline, AND
    // neither a geometry nor a `<p:style>` ref (a style-matrix shape always
    // renders, and a geometry-only shape is kept so a later fill source
    // can't silently vanish it). A shadow alone draws nothing: it is cast
    // by the fill or the outline.
    if paragraphs.is_empty() && paint.fill.is_none() && paint.outline.is_none() && paint.geometry.is_none() && style.is_none() {
        return None;
    }
    let (transform, text_transform) = shape_turn(own_turn, &body, group.turn, frame);
    // A shape of a diagram can have a box for its text besides, which leaves out what the
    // outline takes of the room. Read in such drawings: the box lies where the text is once the
    // shape has turned, and its turn is added to that of the shape, which it undoes for a text
    // that is upright.
    let (frame, text_transform, outline_insets) = match sp.text_box {
        Some((b, turn)) => {
            let frame = px_box(group.apply_box(b.off_x, b.off_y, b.ext_cx, b.ext_cy));
            let turn = Transform::of(Some(own_turn.angle() + turn.angle()), own_turn.flip_h, own_turn.flip_v);
            (frame, shape_turn(turn, &body, group.turn, frame).1, Insets::default())
        }
        None => (frame, text_transform, paint.text.for_text(&transform, &text_transform, false)),
    };
    // Declared: East Asian and stacked vertical text runs across its box, where its letters are
    // upright as they should be, but in lines and not in columns.
    let on_end = text_quarter(&body).filter(|_| matches!(body.vert, Some(STTextVerticalType::Vert | STTextVerticalType::Vert270)));
    let (quarter, stood) = on_end.unwrap_or((0, |insets| insets));
    let (fx, fy, fw, fh) = frame;
    let (tx, ty, tw, th) = if quarter == 0 { frame } else { (fx + (fw - fh) / 2.0, fy + (fh - fw) / 2.0, fh, fw) };
    let insets = stood(text_insets(&body)).inside(stood(outline_insets), tw);
    let text_transform = text_transform.compose(&Transform::of(Some(quarter), false, false).matrix(frame));
    // Insets that are together higher than the box leave the middle between them, and the text
    // is held there. A text that is too high for its room runs over both of its ends if it is
    // held in the middle, and over the top if it is held at the foot. Pictures that PowerPoint
    // made of boxes and ovals show both. Guessed: in other outlines as well.
    let high = th - insets.top - insets.bottom;
    let top = ty + insets.top + high.min(0.0) / 2.0;
    let room = Room {
        frame: (tx + insets.left, top, (tw - insets.left - insets.right).max(0.0), high.max(0.0)),
        anchor: text_anchor(body.anchor),
        is_centred: body.anchor_ctr.unwrap_or(false),
        wrap: text_wrap(&body),
        em_line: Some(EM_LINE),
        keeps_outer: body.spc_first_last_para.unwrap_or(false),
        keeps_top: false,
        foot: f64::INFINITY,
    };
    Some(SlideShape {
        x,
        y,
        w,
        h,
        paint,
        covers: lay(&paragraphs, &room, font_cache).covered,
        paragraphs,
        room,
        transform,
        text_transform,
        link: sp.link.clone(),
    })
}

/// Build one [`SlideConnector`] from a parsed `p:cxnSp` (§19.3.1.19) that its groups put
/// where `group` says. Reads
/// the connector's `a:xfrm` box (off/ext/rot/flipH/flipV), its `prstGeom` preset
/// (`line`/`straightConnector1`/`bentConnector*`/`curvedConnector*`), its `a:ln`
/// outline (colour → its own line fill → `<p:style>` lnRef, width, dash), the
/// shadow that its effects or those of its style cast, and
/// its `a:headEnd`/`a:tailEnd` arrowheads. Returns `None` when no line colour
/// resolves (nothing to stroke) or the box has zero extent (no segment).
fn build_slide_connector(c: &Sp, group: GroupTransform, slide: &Slide) -> Option<SlideConnector> {
    let spr = &c.props.typed;
    let ((x, y, w_px, h_px), Transform { rot, flip_h, flip_v }) = group.place(c.own?, Transform::of_xfrm(spr.transform.as_deref()));
    // A zero-area box is still a valid connector IF one axis is non-zero (a
    // horizontal/vertical line has cy=0 / cx=0). Reject only the truly empty.
    if w_px <= 0.0 && h_px <= 0.0 {
        return None;
    }

    // The flips go into the path, which swaps its ends and so its arrowheads;
    // the rotation then turns the flipped path about the box's centre, as
    // PowerPoint writes a vertical connector: a flat box turned a quarter.
    let (preset, adjs) = preset_geometry(spr).unwrap_or_else(|| ("line".to_string(), Vec::new()));
    let path = connector_path(&preset, &adjs, (w_px, h_px), (flip_h, flip_v));

    // No line → no connector (a connector is its line).
    let scheme = |v: &ooxml_dml::types::STSchemeColorVal| resolve_scheme_color(v, &slide.theme);
    let format = slide.layout.master.format.as_deref();
    let line = shape_line(spr, c.style.as_ref(), format, &scheme)?;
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
        shadow: shape_shadow(spr, c.style.as_ref(), format, &scheme, Transform { rot, ..Transform::default() }),
    })
}

/// The CSS colour a line's fill draws it in, through the slide theme (see
/// [`crate::engine::shape::line_fill_css`]).
pub(crate) fn line_fill_hex(
    fill: Option<&ooxml_dml::types::EGLineFillProperties>,
    theme: &BodyTheme,
) -> Option<String> {
    crate::engine::shape::line_fill_css(fill, &|v| resolve_scheme_color(v, theme))
}
