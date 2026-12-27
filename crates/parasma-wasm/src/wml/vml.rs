//! Word's legacy drawings (`w:pict`, §17.3.3.21, and `w:object`,
//! §17.3.3.19): the VML shapes (ECMA-376 Part 4 §19.1) of documents saved
//! before DrawingML, read through the shared reader (`engine::vml`) into the
//! models Word's DrawingML objects use. A text box, a picture, a shape, a group
//! of them, or a shape not drawn yet is set in the line, or floats at an
//! [`Anchor`], which the float pipeline places and wraps text around as it does
//! a DrawingML anchor's.

use ooxml_wml::types::RunContent;
use ooxml_xml::{PositionedNode, RawXmlElement, RawXmlNode};

use crate::engine::images::PictureStyle;
use crate::engine::raw_shape::space_in;
use crate::engine::raw_xml::{elements, raw_attr, xml_local_name};
use crate::engine::transform::{EmuBox, GroupTransform};
use crate::engine::units::{parse_twips, px_to_emu, twips_to_px};
use crate::engine::vml::{
    imagedata_rel_id, VmlAlign, VmlHBase, VmlKind, VmlPosition, VmlRule, VmlShape, VmlShapeTypes,
    VmlStyle, VmlTextAnchor, VmlTextPath, VmlVBase,
};
use crate::wml::drawing::{
    BoxContent, ExtractedTextBox, GroupMember, Room, TextBoxAnchor, TextBoxFrame, WrapInfo, WrapMode, WrapTextSide,
};
use crate::wml::float::{AnchorAlign, AnchorHRelFrom, AnchorPos, AnchorVRelFrom};
use crate::wml::float_resolve::Anchor;
use crate::wml::linked::text_box_content;
use crate::wml::render::{fitted_size, FitToText};
use crate::wml::section::PageGeometry;
use crate::wml::turned::TextFlow;

/// The elements of a `w:pict` or a `w:object`: its VML shapes and
/// shapetypes, and an object's `o:OLEObject`.
fn vml_elements(children: &[PositionedNode]) -> impl Iterator<Item = &RawXmlElement> {
    children.iter().filter_map(|child| match &child.node {
        RawXmlNode::Element(elem) => Some(elem),
        _ => None,
    })
}

/// The children of a legacy drawing in a run, `None` for anything else.
fn legacy_children(rc: &RunContent) -> Option<&[PositionedNode]> {
    match rc {
        RunContent::Pict(pict) => Some(&pict.extra_children),
        RunContent::Object(object) => Some(&object.extra_children),
        _ => None,
    }
}

/// Whether a VML element is a shape, or a group of them.
fn is_shape(elem: &RawXmlElement) -> bool {
    matches!(
        xml_local_name(&elem.name),
        "shape"
            | "rect"
            | "roundrect"
            | "oval"
            | "line"
            | "polyline"
            | "curve"
            | "arc"
            | "group"
            | "image"
    )
}

/// Call `f` on the shape a legacy drawing in a run draws ([`legacy_vml`]), or on
/// each shape of the group it draws, to change.
pub(crate) fn each_drawn_shape(rc: &mut RunContent, f: &mut dyn FnMut(&mut RawXmlElement)) {
    fn shapes(elem: &mut RawXmlElement, f: &mut dyn FnMut(&mut RawXmlElement)) {
        if xml_local_name(&elem.name) != "group" {
            return f(elem);
        }
        for child in &mut elem.children {
            match child {
                RawXmlNode::Element(e) if is_shape(e) => shapes(e, f),
                _ => {}
            }
        }
    }
    let children = match rc {
        RunContent::Pict(pict) => &mut pict.extra_children,
        RunContent::Object(object) => &mut object.extra_children,
        _ => return,
    };
    let drawn = children.iter_mut().find_map(|child| match &mut child.node {
        RawXmlNode::Element(elem) if is_shape(elem) => Some(elem),
        _ => None,
    });
    if let Some(elem) = drawn {
        shapes(elem, f);
    }
}

/// What a legacy drawing draws.
pub(crate) enum Legacy {
    /// A text box, a shape with no text, or a group of shapes; or, its content
    /// `None` and its paint none, a shape not drawn yet, which takes its room and
    /// nothing more.
    Shape(Box<ExtractedTextBox>),
    /// A picture: a VML picture, an object's preview or a signature line's,
    /// by its relationship id, drawn `size` px with `style`.
    Picture {
        rel_id: String,
        size: (f64, f64),
        style: Option<Box<PictureStyle>>,
    },
    /// A horizontal rule set in the line, `shape` its paint and its height,
    /// as wide as `rule` makes it in the line it is laid in.
    Rule {
        shape: Box<ExtractedTextBox>,
        rule: VmlRule,
    },
}

/// What the legacy drawing `rc` (a `w:pict` or a `w:object`) draws and
/// where it floats, `None` when it is set in the line ([`anchor`]): its VML
/// shape, read with the shapetypes beside it. `None` for any other run
/// content, for a drawing with no shape, and for a hidden shape
/// (`visibility:hidden`, Part 4 §19.1.2.19).
///
/// - A shape that floats and gives its width or height as a share of a box
///   of the page takes that share of it ([`relative_size`]).
/// - A text box is its story, in the paint the shape gives it, its frame 200
///   by 100 px when its style names no size. One whose `v:textbox` says
///   `mso-fit-shape-to-text` (Part 4 §19.1.2.22) is as tall as `fit` makes
///   it, whatever its written or relative height, and keeps that height
///   where there is no `fit`. Declared: only its height fits, its width
///   stays. Its shape's `mso-wrap-style` (§19.1.2.19), whose `none` does not
///   wrap its text, is not read: the text wraps at the box's width.
/// - A picture (Part 4 §19.1.2.11) draws what its `v:imagedata` names. An
///   object (§17.3.3.19) draws its preview, which shows its content or its
///   icon (§19.2.2.20 `OLEObject@DrawAspect`), and a signature line
///   (§19.2.2.30) its own preview, alike.
/// - Plain-text WordArt, Word's text watermark among it, draws its text
///   path across its frame ([`text_path`]).
/// - A rectangle, a rounded one, an oval, a line, a straight connector and
///   a shape whose path is its frame draw their outline
///   ([`VmlShape::geometry`]): its fill, its line and the line's heads, its
///   shadow, turned and mirrored as the shape is ([`shape_of`]).
/// - A horizontal rule set in the line lies across it ([`Legacy::Rule`]), a
///   bar as tall as its style says. One that floats, or is in a group, is the
///   rectangle it is.
/// - A group (Part 4 §19.1.2.7) draws the shapes in it ([`group_members`]).
/// - Any other shape (warped WordArt, a shape whose path is not drawn) and a
///   picture with no relationship take their room in the line and draw nothing.
///
/// MEASURED IN WORD: an object is shown at its shape's `style` size, not at
/// `dxaOrig` and `dyaOrig`, which size only what the shape does not.
///
/// Declared:
/// - The shapetypes a shape can name are those in its own `w:pict` or
///   `w:object` and Word's standard ones; one defined in another drawing of
///   its part (Part 4 §19.1.2.20) is not found.
/// - A shape not drawn yet that floats takes no room: it is left out.
/// - Any shape but a text box that has no size, from its style or, for an
///   object, from `dxaOrig` and `dyaOrig`, is left out.
pub(crate) fn legacy_drawing(
    rc: &RunContent,
    fit: Option<FitToText>,
) -> Option<(Legacy, Option<Anchor>)> {
    let children = legacy_children(rc)?;
    let original = |at: Option<&String>| at.and_then(|t| parse_twips(t)).map(twips_to_px);
    let inserted = match rc {
        RunContent::Object(object) => (
            original(object.dxa_orig.as_ref()),
            original(object.dya_orig.as_ref()),
        ),
        _ => (None, None),
    };
    legacy_vml(children, inserted, fit)
}

/// What the VML `children` of a legacy drawing draw and where they float,
/// as [`legacy_drawing`] reads them; `(dxa, dya)` is the size an object was
/// first inserted at, px, which sizes what its shape does not. A picture
/// bullet's `w:pict` (§17.9.20) is read here too.
pub(crate) fn legacy_vml(
    children: &[PositionedNode],
    (dxa, dya): (Option<f64>, Option<f64>),
    fit: Option<FitToText>,
) -> Option<(Legacy, Option<Anchor>)> {
    let types = VmlShapeTypes::new(vml_elements(children));
    let elem = vml_elements(children).find(|elem| is_shape(elem))?;
    let shape = VmlShape::read(elem, &types);
    if shape.style.hidden {
        return None;
    }
    let written = match (&shape.kind, shape.style.size) {
        (VmlKind::TextBox { .. }, (Some(w), Some(h))) => (w, h),
        (VmlKind::TextBox { .. }, _) => (200.0, 100.0),
        (VmlKind::Rule(rule), (_, height)) if shape.style.position != VmlPosition::Absolute => {
            // Its frame's rectangle, whatever width its line gives it.
            let mut bar = shape_of(&shape, (0.0, height?));
            bar.frame.paint.geometry = None;
            return Some((Legacy::Rule { shape: Box::new(bar), rule: *rule }, None));
        }
        (_, (w, h)) => (w.or(dxa)?, h.or(dya)?),
    };
    let size = relative_size(&shape.style, written);
    let drawn = drawn(elem, &shape, &types, size, fit);
    // A text box that fits its text has a size of its own.
    let size = match &drawn {
        Some(Legacy::Shape(shape)) => shape.size,
        _ => size,
    };
    match (drawn, anchor(elem, &shape.style, size)) {
        (Some(drawn), anchor) => Some((drawn, anchor)),
        (None, None) => Some((
            Legacy::Shape(Box::new(ExtractedTextBox {
                content: None,
                size,
                frame: TextBoxFrame::default(),
            })),
            None,
        )),
        (None, Some(_)) => None,
    }
}

/// What the shape `elem`, read as `shape`, draws on a frame `size` px, or as
/// tall as `fit` makes its text; `None` for one that is not drawn yet.
fn drawn<'a>(
    elem: &'a RawXmlElement,
    shape: &VmlShape<'a>,
    types: &VmlShapeTypes<'a>,
    size: (f64, f64),
    fit: Option<FitToText>,
) -> Option<Legacy> {
    let drawn = match &shape.kind {
        VmlKind::TextBox { .. } => text_box(elem, shape, size, fit)?,
        VmlKind::TextPath(path) => text_path(shape, path.clone(), size),
        VmlKind::Group(space) => group(elem, shape, types, *space, size),
        kind => {
            let rel_id = match kind {
                VmlKind::Picture(imagedata) => imagedata_rel_id(imagedata),
                _ => None,
            };
            if let Some(rel_id) = rel_id {
                let style = shape.picture_style();
                return Some(Legacy::Picture { rel_id: rel_id.to_owned(), size, style });
            }
            shape.geometry?;
            shape_of(shape, size)
        }
    };
    Some(Legacy::Shape(Box::new(drawn)))
}

/// The group `elem` (Part 4 §19.1.2.7), read as `shape`, `size` px: what is in
/// it ([`group_members`]), its coordinate space `space` laid onto its frame, in
/// the model of a DrawingML group ([`BoxContent::Group`]). It draws nothing of
/// its own: a fill, a line or a shadow in its markup is not read.
fn group<'a>(
    elem: &'a RawXmlElement,
    shape: &VmlShape<'a>,
    types: &VmlShapeTypes<'a>,
    space: EmuBox,
    size: (f64, f64),
) -> ExtractedTextBox {
    let [ext_cx, ext_cy] = [size.0, size.1].map(px_to_emu);
    let frame = EmuBox { off_x: 0, off_y: 0, ext_cx, ext_cy };
    let mut members = Vec::new();
    if let Some(place) = GroupTransform::IDENTITY.inside(frame, space_in(space, frame), shape.style.turn) {
        group_members(elem, types, place, &mut members);
    }
    ExtractedTextBox {
        content: Some(BoxContent::Group(members)),
        size,
        // What is in it stands where this turn has put it already.
        frame: TextBoxFrame { transform: shape.style.turn, ..TextBoxFrame::default() },
    }
}

/// Add to `out` what `group` holds, in document order, the shapes of the groups
/// in it among them, put where `place` puts its coordinate space: each as it is
/// drawn by itself ([`drawn`]), on the frame and with the turn it gets there.
///
/// Declared, not measured in Word:
/// - What holds for the members of a DrawingML group holds here: line widths,
///   text and its margins keep their size, and a text box keeps its frame where
///   it says that it fits its text.
/// - Where the style of a shape in a group places or sizes it by the page
///   (`mso-position-horizontal`, `mso-width-percent`), which Word writes on those
///   it groups, that is not read. Its place in the group holds.
/// - A shape that gives no width or no height is not drawn, nor one that is not
///   drawn outside a group ([`legacy_drawing`]). `z-index` is not read: they
///   paint in document order.
fn group_members<'a>(
    group: &'a RawXmlElement,
    types: &VmlShapeTypes<'a>,
    place: GroupTransform,
    out: &mut Vec<GroupMember>,
) {
    for elem in elements(group).filter(|elem| is_shape(elem)) {
        let mut shape = VmlShape::read(elem, types);
        let Some(frame) = shape.style.frame().filter(|_| !shape.style.hidden) else {
            continue;
        };
        if let VmlKind::Group(space) = shape.kind {
            if let Some(place) = place.inside(frame, space_in(space, frame), shape.style.turn) {
                group_members(elem, types, place, out);
            }
            continue;
        }
        let (at, turn) = place.place(frame, shape.style.turn);
        shape.style.turn = turn;
        out.extend(match drawn(elem, &shape, types, (at.2, at.3), None) {
            Some(Legacy::Shape(shape)) => {
                let ExtractedTextBox { content, frame, .. } = *shape;
                Some(GroupMember::Shape { at, frame: Box::new(frame), content })
            }
            Some(Legacy::Picture { rel_id, style, .. }) => Some(GroupMember::picture(at, rel_id, style)),
            Some(Legacy::Rule { .. }) | None => None,
        });
    }
}

thread_local! {
    /// The page the floating legacy shapes read now take their relative
    /// sizes against ([`size_against`]); `None` outside one.
    static PAGE: std::cell::Cell<Option<PageBox>> = const { std::cell::Cell::new(None) };
}

/// A page's width and height and its margins, px: what a relative size is a
/// share of.
#[derive(Clone, Copy, Default)]
pub(crate) struct PageBox {
    pub(crate) width: f64,
    height: f64,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

/// Size the floating legacy shapes read while the returned guard lives
/// against the page of `geo`: the host of a section's layout holds it while
/// it reads the section's paragraphs, which size their shapes as they read
/// them ([`relative_size`]), and while it lays out the story of a floating
/// text box it places, whose shapes were sized so when the box was fitted.
pub(crate) fn size_against(geo: &PageGeometry) -> PageScope {
    PageBox::of(geo).publish()
}

impl PageBox {
    pub(crate) fn of(geo: &PageGeometry) -> Self {
        PageBox {
            width: geo.width_px,
            height: geo.height_px,
            left: geo.margin_left_px,
            top: geo.margin_top_px,
            right: geo.margin_right_px,
            bottom: geo.margin_bottom_px,
        }
    }

    /// As [`size_against`] this page.
    pub(crate) fn publish(self) -> PageScope {
        PageScope(PAGE.with(|p| p.replace(Some(self))))
    }

    /// Itself as a key: equal for equal pages only.
    pub(crate) fn key(&self) -> [u64; 6] {
        [self.width, self.height, self.left, self.top, self.right, self.bottom].map(f64::to_bits)
    }
}

/// How high the text of the page being laid out can be, between its margins, px
/// ([`size_against`]); `None` where no page is published.
pub(crate) fn page_text_height() -> Option<f64> {
    PAGE.with(|p| p.get()).map(|page| page.height - page.top - page.bottom)
}

/// The page shapes were sized against before [`size_against`], put back when
/// this is dropped.
#[must_use = "the page holds only while the guard lives"]
pub(crate) struct PageScope(Option<PageBox>);

impl Drop for PageScope {
    fn drop(&mut self) {
        PAGE.with(|p| p.set(self.0));
    }
}

/// The size of a floating shape written `size` px: on each axis its style
/// gives as a share of a box of the page
/// ([`VmlShare`](crate::engine::vml::VmlShare)), that share of that box of
/// the page being laid out ([`size_against`]), and as written on the other.
/// `margin` is the page inside its margins, `page` the page, the default,
/// and a margin area the strip of that margin. A text box that fits its text
/// then takes its text's height whatever its relative height
/// ([`legacy_drawing`]).
///
/// MEASURED IN WORD, by page counts: a floating text box whose height is a
/// share of `margin` is that share of the page inside its margins, not the
/// height it was written at.
///
/// Declared, not measured:
/// - A width is a share of its box as a height is, and the other boxes are
///   shares as `margin` is. That `page` is the default is the drawing
///   format's (MS-ODRAW §2.3.5.5, §2.3.5.6); a base that names no box of the
///   page (`text`, `char`, `line`) reads as the page.
/// - `margin` is the page less the margins its section writes, where the
///   `margin` a shape is placed from is the body band a header taller than
///   its margin pushes down (`wml::float_resolve`).
/// - The inner and outer margin areas are those of an odd page, the left
///   and the top inner: the page a shape lands on is not known when it is
///   sized.
/// - A shape set in the line keeps its written size.
fn relative_size(style: &VmlStyle, (width, height): (f64, f64)) -> (f64, f64) {
    let Some(page) = PAGE
        .with(|p| p.get())
        .filter(|_| style.position == VmlPosition::Absolute)
    else {
        return (width, height);
    };
    let (across, down) = style.relative_size;
    let across = across.map_or(width, |share| {
        share.fraction
            * match share.base.unwrap_or(VmlHBase::Page) {
                VmlHBase::Margin => page.width - page.left - page.right,
                VmlHBase::LeftMarginArea | VmlHBase::InnerMarginArea => page.left,
                VmlHBase::RightMarginArea | VmlHBase::OuterMarginArea => page.right,
                VmlHBase::Page | VmlHBase::Text | VmlHBase::Char => page.width,
            }
    });
    let down = down.map_or(height, |share| {
        share.fraction
            * match share.base.unwrap_or(VmlVBase::Page) {
                VmlVBase::Margin => page.height - page.top - page.bottom,
                VmlVBase::TopMarginArea | VmlVBase::InnerMarginArea => page.top,
                VmlVBase::BottomMarginArea | VmlVBase::OuterMarginArea => page.bottom,
                VmlVBase::Page | VmlVBase::Text | VmlVBase::Line => page.height,
            }
    });
    (across, down)
}

/// The text box `elem`, read as `shape`, `size` px, or as tall as `fit` makes its
/// text when it says that it fits it: the shape ([`shape_of`]) with its story, or
/// its part of one. `None` where that cannot be read, or for no text box.
fn text_box(
    elem: &RawXmlElement,
    shape: &VmlShape,
    mut size: (f64, f64),
    fit: Option<FitToText>,
) -> Option<ExtractedTextBox> {
    let VmlKind::TextBox { story, insets, fit_to_text, flow } = shape.kind else {
        return None;
    };
    let content = text_box_content(elem, story)?;
    let (flow, text_transform) = TextFlow::of_vml(flow, shape.style.turn);
    if let Some(fit) = fit.filter(|_| fit_to_text && !flow.is_on_end()) {
        size = fitted_size(fit, &content, size, insets, shape.paint(size).text);
    }
    let mut text_box = shape_of(shape, size);
    text_box.content = Some(content);
    text_box.frame.anchor = match shape.style.text_anchor {
        VmlTextAnchor::Top => TextBoxAnchor::Top,
        VmlTextAnchor::Middle => TextBoxAnchor::Center,
        VmlTextAnchor::Bottom => TextBoxAnchor::Bottom,
    };
    text_box.frame.flow = flow;
    text_box.frame.text_transform = text_transform;
    text_box.frame.set_insets(insets, size);
    Some(text_box)
}

/// The shape `shape` with no content, `size` px: its paint on its frame
/// ([`VmlShape::paint`]), turned and mirrored as its style says
/// ([`VmlStyle::turn`]).
fn shape_of(shape: &VmlShape, size: (f64, f64)) -> ExtractedTextBox {
    ExtractedTextBox {
        content: None,
        size,
        frame: TextBoxFrame {
            paint: shape.paint(size),
            transform: shape.style.turn,
            ..TextBoxFrame::default()
        },
    }
}

/// The plain-text WordArt `shape`, which stretches `path` across its frame,
/// `size` px (Part 4 §19.1.2.23): drawn in the shape's fill colour at its
/// opacity, turning and mirroring as the shape does. The frame itself draws
/// nothing.
///
/// Deviation, declared: a text path that names no fill colour is drawn
/// silver, not the format's white, which on a white page would hide it;
/// what Word draws there is not measured. The text is drawn in its colour
/// even when the fill is off, and the shape's stroke and shadow are not
/// drawn. Not measured: a flipped text path mirrors its text.
fn text_path(shape: &VmlShape, path: VmlTextPath, size: (f64, f64)) -> ExtractedTextBox {
    let turn = shape.style.turn;
    let color = if shape.fill.named {
        shape.fill.color.clone()
    } else {
        "#C0C0C0".to_string()
    };
    ExtractedTextBox {
        content: Some(BoxContent::TextPath {
            path,
            color,
            opacity: shape.fill.opacity,
        }),
        size,
        frame: TextBoxFrame {
            transform: turn,
            text_transform: turn,
            ..TextBoxFrame::default()
        },
    }
}

/// The relationship ids of the pictures of the legacy drawing `rc`: each
/// `v:imagedata`'s ([`imagedata_rel_id`]) in its shapes. Those in the story
/// of a text box are its paragraphs' (`content_walk::walk_drawn`). Empty for
/// any other run content.
pub(crate) fn legacy_picture_rel_ids(rc: &RunContent) -> Vec<&str> {
    fn walk<'a>(elem: &'a RawXmlElement, out: &mut Vec<&'a str>) {
        match xml_local_name(&elem.name) {
            "imagedata" => out.extend(imagedata_rel_id(elem)),
            "txbxContent" => return,
            _ => {}
        }
        for child in &elem.children {
            if let RawXmlNode::Element(child) = child {
                walk(child, out);
            }
        }
    }
    let mut out = Vec::new();
    for elem in legacy_children(rc).into_iter().flat_map(vml_elements) {
        walk(elem, &mut out);
    }
    out
}

/// Where the shape `elem`, whose style is `style` and whose frame is `size`
/// px, floats, and how text wraps around it (its `w10:wrap`, Part 4
/// §19.3.2.6), in the model a DrawingML anchor makes. `None` unless its
/// `position` is `absolute` (Part 4 §19.1.2.19): it is set in the line.
///
/// MEASURED IN WORD:
/// - A shape with no `w10:wrap` floats and keeps no text out, against
///   §19.3.2.6, which sets it in the line. So does one whose `w10:wrap`
///   names no `type`, as Word writes it for its watermarks.
/// - A negative `z-index` puts the shape behind the text, and text still
///   wraps around it as its `w10:wrap` says.
/// - With no `mso-position-vertical-relative`, and a `w10:wrap` naming no
///   `anchory`, the shape is placed from its paragraph (`text`), as
///   §19.1.2.19 gives the default, not from the `page` §19.3.2.6 gives a
///   wrap with no `anchory`.
/// - Word's `top-margin-area` and `bottom-margin-area` are the strips of the
///   page's top and bottom margins.
///
/// Declared, not measured:
/// - The left, right, inner and outer margin areas are the strips of those
///   margins, as the top and bottom ones are.
/// - `tight` and `through` wrap as `square`: the wrap polygon
///   (`wrapcoords`) is not read.
/// - On an axis whose base the style does not name, the wrap's `anchorx`
///   or `anchory` (§19.3.2.6) names it, and a wrap naming none leaves
///   `text` across as down; where the style names one, the style's holds.
///   Word writes both on its own watermarks, and they agree there.
/// - A `relative` shape is set in the line as a `static` one is, its offset
///   not applied.
/// - The shape's room is its frame: VML gives it nothing more.
fn anchor(elem: &RawXmlElement, style: &VmlStyle, size: (f64, f64)) -> Option<Anchor> {
    if style.position != VmlPosition::Absolute {
        return None;
    }
    let wrap = elem.children.iter().find_map(|c| match c {
        RawXmlNode::Element(e) if xml_local_name(&e.name) == "wrap" => Some(e),
        _ => None,
    });
    let wrap_attr = |name| wrap.and_then(|w| raw_attr(w, name));
    let h_base = style.h.base.or_else(|| VmlHBase::read(wrap_attr("anchorx")));
    let v_base = style.v.base.or_else(|| VmlVBase::read(wrap_attr("anchory")));
    let [dist_l, dist_t, dist_r, dist_b] = style.wrap_distance;
    Some(Anchor {
        width_px: size.0,
        height_px: size.1,
        pos_h: position(style.h.align, style.offset.0),
        pos_v: position(style.v.align, style.offset.1),
        h_relative_from: match h_base.unwrap_or_default() {
            VmlHBase::Text => AnchorHRelFrom::Column,
            VmlHBase::Margin => AnchorHRelFrom::Margin,
            VmlHBase::Page => AnchorHRelFrom::Page,
            VmlHBase::Char => AnchorHRelFrom::Character,
            VmlHBase::LeftMarginArea => AnchorHRelFrom::LeftMargin,
            VmlHBase::RightMarginArea => AnchorHRelFrom::RightMargin,
            VmlHBase::InnerMarginArea => AnchorHRelFrom::InsideMargin,
            VmlHBase::OuterMarginArea => AnchorHRelFrom::OutsideMargin,
        },
        v_relative_from: match v_base.unwrap_or_default() {
            VmlVBase::Text => AnchorVRelFrom::Paragraph,
            VmlVBase::Margin => AnchorVRelFrom::Margin,
            VmlVBase::Page => AnchorVRelFrom::Page,
            VmlVBase::Line => AnchorVRelFrom::Line,
            VmlVBase::TopMarginArea => AnchorVRelFrom::TopMargin,
            VmlVBase::BottomMarginArea => AnchorVRelFrom::BottomMargin,
            VmlVBase::InnerMarginArea => AnchorVRelFrom::InsideMargin,
            VmlVBase::OuterMarginArea => AnchorVRelFrom::OutsideMargin,
        },
        behind_text: style.z_index < 0,
        wrap: WrapInfo {
            mode: match wrap_attr("type") {
                Some("square" | "tight" | "through") => WrapMode::Square,
                Some("topAndBottom") => WrapMode::TopAndBottom,
                _ => WrapMode::None,
            },
            wrap_text: match wrap_attr("side") {
                Some("left") => WrapTextSide::Left,
                Some("right") => WrapTextSide::Right,
                Some("largest") => WrapTextSide::Largest,
                _ => WrapTextSide::BothSides,
            },
            room: Room::default(),
            dist_t,
            dist_b,
            dist_l,
            dist_r,
        },
        text_after: 0,
    })
}

/// A shape's place on one axis: aligned in its base, or at its `offset`.
fn position(align: Option<VmlAlign>, offset: f64) -> AnchorPos {
    let Some(align) = align else {
        return AnchorPos::Offset(offset);
    };
    AnchorPos::Align(match align {
        VmlAlign::Left => AnchorAlign::Left,
        VmlAlign::Center => AnchorAlign::Center,
        VmlAlign::Right => AnchorAlign::Right,
        VmlAlign::Top => AnchorAlign::Top,
        VmlAlign::Bottom => AnchorAlign::Bottom,
        VmlAlign::Inside => AnchorAlign::Inside,
        VmlAlign::Outside => AnchorAlign::Outside,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `w:pict` (§17.3.3.21) holding `shape`.
    fn pict(shape: &str) -> RunContent {
        let mut reader = quick_xml::Reader::from_str(shape);
        let elem = loop {
            match reader.read_event().expect("xml") {
                quick_xml::events::Event::Start(e) => {
                    break RawXmlElement::from_reader(&mut reader, &e).expect("element")
                }
                quick_xml::events::Event::Eof => panic!("no element"),
                _ => {}
            }
        };
        let mut pict = ooxml_wml::types::CTPicture::default();
        pict.extra_children
            .push(PositionedNode::new(0, RawXmlNode::Element(elem)));
        RunContent::Pict(Box::new(pict))
    }

    /// Part 4 §19.1.2.19: a VML shape is filled unless it says not, and its
    /// fill colour is white unless it names one.
    #[test]
    fn a_vml_text_box_with_no_fill_colour_paints_white() {
        let story = "<v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox>";
        let paint = |attrs: &str| {
            let drawn = legacy_drawing(
                &pict(&format!(
                    r#"<v:shape style="width:100pt;height:50pt"{attrs}>{story}</v:shape>"#
                )),
                None,
            );
            let Some((Legacy::Shape(text_box), None)) = drawn else {
                panic!("a text box in the line")
            };
            text_box.frame.paint
        };
        assert_eq!(paint("").solid_fill_hex(), Some("#FFFFFF"));
        assert_eq!(paint(r#" filled="f""#).solid_fill_hex(), None);
        let line = paint("").outline.expect("a line");
        assert_eq!(
            (line.color.as_str(), line.width_px),
            ("#000000", 1.0),
            "black, 0.75 pt"
        );
    }
}
