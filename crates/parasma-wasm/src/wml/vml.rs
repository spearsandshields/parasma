//! Word's legacy drawings (`w:pict`, §17.3.3.21): the VML shapes (ECMA-376
//! Part 4 §19.1) of documents saved before DrawingML, read through the shared
//! reader (`engine::vml`) into the models Word's DrawingML objects use. A
//! text box is set in the line, or floats at an [`Anchor`], which the float
//! pipeline places and wraps text around as it does a DrawingML anchor's.

use ooxml_wml::types::CTPicture;
use ooxml_xml::{PositionedNode, RawXmlElement, RawXmlNode};

use crate::engine::raw_xml::{raw_attr, xml_local_name};
use crate::engine::transform::Transform;
use crate::engine::vml::{
    VmlAlign, VmlHBase, VmlKind, VmlPosition, VmlShape, VmlShapeTypes, VmlStyle, VmlTextAnchor,
    VmlVBase,
};
use crate::wml::drawing::{
    find_txbx_content_in, BoxContent, ExtractedTextBox, Insets, Room, TextBoxAnchor, TextBoxFrame,
    WrapInfo, WrapMode, WrapTextSide,
};
use crate::wml::float::{AnchorAlign, AnchorHRelFrom, AnchorPos, AnchorVRelFrom};
use crate::wml::float_resolve::Anchor;

/// The elements of a `w:pict` or a `w:object`: its VML shapes and
/// shapetypes, and an object's `o:OLEObject`.
pub(crate) fn vml_elements(children: &[PositionedNode]) -> impl Iterator<Item = &RawXmlElement> {
    children.iter().filter_map(|child| match &child.node {
        RawXmlNode::Element(elem) => Some(elem),
        _ => None,
    })
}

/// The text box of a `w:pict` and where it floats, `None` when it is set in
/// the line ([`anchor`]). The box is its first VML shape, rectangle, rounded
/// rectangle or oval whose `v:textbox` holds a story, in the paint the shape
/// gives it. `None` when it has none, or when that shape is hidden
/// (`visibility:hidden`, Part 4 §19.1.2.19).
///
/// Declared: the shapetypes a shape can name are those in its own `w:pict`
/// and Word's standard ones; one defined in another `w:pict` of its part
/// (Part 4 §19.1.2.20) is not found.
pub(crate) fn pict_text_box(pict: &CTPicture) -> Option<(ExtractedTextBox, Option<Anchor>)> {
    let types = VmlShapeTypes::new(vml_elements(&pict.extra_children));
    let (elem, shape, story, insets) = vml_elements(&pict.extra_children)
        .filter(|elem| {
            matches!(
                xml_local_name(&elem.name),
                "shape" | "rect" | "roundrect" | "oval"
            )
        })
        .map(|elem| (elem, VmlShape::read(elem, &types)))
        .find_map(|(elem, shape)| {
            let VmlKind::TextBox { textbox, insets } = shape.kind else {
                return None;
            };
            Some((elem, shape, find_txbx_content_in(textbox)?, insets))
        })?;
    if shape.style.hidden {
        return None;
    }
    let size = match shape.style.size {
        (Some(w), Some(h)) => (w, h),
        _ => (200.0, 100.0),
    };
    let [left, top, right, bottom] = insets;
    let text_box = ExtractedTextBox {
        content: Some(BoxContent::Story(story)),
        size,
        frame: TextBoxFrame {
            paint: shape.paint(),
            insets: Insets {
                left,
                top,
                right,
                bottom,
            },
            anchor: match shape.style.text_anchor {
                VmlTextAnchor::Top => TextBoxAnchor::Top,
                VmlTextAnchor::Middle => TextBoxAnchor::Center,
                VmlTextAnchor::Bottom => TextBoxAnchor::Bottom,
            },
            text_color: None,
            // Deviation, declared: the `rotation` and `flip` of the shape's
            // `style` (Part 4 §19.1.2.19) are not read; the box draws upright.
            transform: Transform::default(),
            text_transform: Transform::default(),
        },
    };
    Some((text_box, anchor(elem, &shape.style, size)))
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
/// - With no `mso-position-vertical-relative` the shape is placed from its
///   paragraph (`text`), as §19.1.2.19 gives the default.
/// - Word's `top-margin-area` and `bottom-margin-area` are the strips of the
///   page's top and bottom margins.
///
/// Declared, not measured:
/// - The left, right, inner and outer margin areas are the strips of those
///   margins, as the top and bottom ones are.
/// - `tight` and `through` wrap as `square`: the wrap polygon
///   (`wrapcoords`) is not read.
/// - `w10:wrap`'s `anchorx` and `anchory` are not read: the style's bases
///   place the shape.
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
    let [dist_l, dist_t, dist_r, dist_b] = style.wrap_distance;
    Some(Anchor {
        width_px: size.0,
        height_px: size.1,
        pos_h: position(style.h.align, style.offset.0),
        pos_v: position(style.v.align, style.offset.1),
        h_relative_from: match style.h.base {
            VmlHBase::Text => AnchorHRelFrom::Column,
            VmlHBase::Margin => AnchorHRelFrom::Margin,
            VmlHBase::Page => AnchorHRelFrom::Page,
            VmlHBase::Char => AnchorHRelFrom::Character,
            VmlHBase::LeftMarginArea => AnchorHRelFrom::LeftMargin,
            VmlHBase::RightMarginArea => AnchorHRelFrom::RightMargin,
            VmlHBase::InnerMarginArea => AnchorHRelFrom::InsideMargin,
            VmlHBase::OuterMarginArea => AnchorHRelFrom::OutsideMargin,
        },
        v_relative_from: match style.v.base {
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
    fn pict(shape: &str) -> CTPicture {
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
        let mut pict = CTPicture::default();
        pict.extra_children
            .push(ooxml_xml::PositionedNode::new(0, RawXmlNode::Element(elem)));
        pict
    }

    /// Part 4 §19.1.2.19: a VML shape is filled unless it says not, and its
    /// fill colour is white unless it names one.
    #[test]
    fn a_vml_text_box_with_no_fill_colour_paints_white() {
        let story = "<v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox>";
        let paint = |attrs: &str| {
            let (text_box, _) = pict_text_box(&pict(&format!(
                r#"<v:shape style="width:100pt;height:50pt"{attrs}>{story}</v:shape>"#
            )))
            .expect("a text box");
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
