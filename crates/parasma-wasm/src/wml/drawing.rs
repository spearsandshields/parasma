//! DrawingML / VML float + text-box PARSE cluster (§20.4.2 anchored drawings,
//! §17.3.3 pictures). Resolves anchor position + text-wrap data (`WrapInfo`/
//! `WrapMode`/`WrapTextSide`) from a `<w:drawing>`/`<w:pict>`, and extracts
//! text-box content + shape chrome (fill/border) for both DrawingML shapes
//! (`wsp`) and legacy VML shapes. Verbatim relocation from `lib.rs`;
//! consumed cross-module by `wml::linebreak` (anchor/textbox extraction) and
//! `wml::float` (the wrap data types). The exclusion geometry + line packer
//! that *consume* `WrapInfo` live in `wml::float`; the anchor-position model
//! types (`AnchorPos`/`AnchorAlign`/`AnchorHRelFrom`/`AnchorVRelFrom`) also
//! live in `wml::float`, and what they add up to ([`Anchor`]) in
//! `wml::float_resolve`.
//!
//! Purity is enforced by the oracle snapshot tests — their geometry hashes
//! must not drift on a pure move.

use crate::engine::color::vml_color_to_css;
use crate::engine::fonts::ThemeFonts;
use crate::engine::images::{ImageCrop, PictureStyle, RelativeRect};
use crate::engine::shape::{color_css, ShapeFill, ShapeOutline, ShapePaint};
use crate::engine::transform::{EmuBox, GroupTransform, Transform, Xywh};
use crate::engine::units::{css_length_to_px, emu_to_px};
use crate::engine::raw_xml::{raw_attr, xml_local_name};
use crate::engine::vml::vml_find_descendant;
use crate::wml::float::{AnchorAlign, AnchorHRelFrom, AnchorPos, AnchorVRelFrom};
use crate::wml::float_resolve::Anchor;
use crate::wml::page::AnchoredImageLayout;
use ooxml_dml::types::{CTShapeProperties, STSchemeColorVal, ShapeStyle};
use ooxml_wml::ext::DrawingExt;
use ooxml_wml::types::CTTxbxContent;

/// §20.4.2 text-wrap mode for a floating drawing object. `None` = the object
/// overlaps text (no exclusion); the rest create exclusion regions.
#[derive(Clone)]
pub(crate) enum WrapMode {
    /// §20.4.2.15 wrapNone — no exclusion; object floats over/behind text.
    None,
    /// §20.4.2.17 wrapSquare — text avoids the object's bounding rectangle.
    Square,
    /// §20.4.2.19 wrapTight, §20.4.2.18 wrapThrough — text follows a polygon
    /// outline. `polygon` is the closed vertex ring in *page px* (already
    /// mapped from the 21600-relative coords against the object box). When
    /// absent (malformed doc), callers fall back to Square.
    Polygon { polygon: Option<Vec<(f64, f64)>> },
    /// §20.4.2.20 wrapTopAndBottom — text stops above and resumes below.
    TopAndBottom,
}

/// §20.4.3.7 ST_WrapText — side(s) of a float text may flow on.
#[derive(Clone, Copy)]
pub(crate) enum WrapTextSide { BothSides, Left, Right, Largest }

/// The room a drawing takes beyond its frame, px on each side: a line holds
/// its frame grown by it, and wrapped text keeps out of the same box. One
/// value for pictures, charts, diagrams, shapes, groups and canvases, inline
/// and anchored, read once with the drawing. What marks a drawing (a click, a
/// selection, a link) is on its frame, not on its room.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Room {
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
}

impl Room {
    /// The room of `drawing`, whose frame is `size` px big (`wp:extent`,
    /// §20.4.2.7) and turns by `turn`.
    ///
    /// MEASURED IN WORD, for pictures, shapes, groups and canvases, in a line
    /// and anchored (a canvas never turns):
    /// - Its own `wp:effectExtent` (§20.4.2.6) on every side, not the one of
    ///   its wrap element (§20.4.2.20). A negative one takes room away.
    /// - From compatibility mode 14 on, what standing its frame on end adds:
    ///   a turn counts as its nearest quarter turn, and what the drawing
    ///   covers beyond that is not computed, because the file's
    ///   `effectExtent` holds it.
    /// - In mode 12, and in a document that names no mode, nothing for the
    ///   turn: the frame counts as if it did not turn. Word 2007 wrote all of
    ///   a turn's growth into `effectExtent`.
    ///
    /// Declared, not measured:
    /// - Mode 13 counts as mode 12.
    /// - A negative `effectExtent` was measured at the bottom of an inline
    ///   shape only. It is read alike on every side, and anchored. The box
    ///   [`around`](Self::around) the frame never gets smaller than nothing.
    /// - Charts and diagrams follow the same rule.
    ///
    /// The distances an inline drawing keeps from the text (`wp:inline`
    /// `distL`, `distT`, `distR`, `distB`, §20.4.2.8) are part of its room.
    /// An anchored one's are its wrapping's ([`WrapInfo`]).
    pub(crate) fn of(drawing: &ooxml_wml::types::CTDrawing, (w, h): (f64, f64), turn: Transform) -> Self {
        let Some(holder) = holder(drawing) else { return Room::default() };
        let sides = |e: Option<&ooxml_xml::RawXmlElement>, names: [&str; 4]| {
            names.map(|name| e.and_then(|e| raw_attr(e, name)).and_then(|v| v.trim().parse().ok()).map_or(0.0, emu_to_px))
        };
        let effect = sides(child(holder, "effectExtent"), ["l", "t", "r", "b"]);
        let inline = (xml_local_name(&holder.name) == "inline").then_some(holder);
        let dist = sides(inline, ["distL", "distT", "distR", "distB"]);
        let wider = if turn.on_end() && crate::COMPAT_MODE.with(|c| c.get()) >= 14 { (h - w) / 2.0 } else { 0.0 };
        Room {
            left: effect[0] + dist[0] + wider,
            top: effect[1] + dist[1] - wider,
            right: effect[2] + dist[2] + wider,
            bottom: effect[3] + dist[3] - wider,
        }
    }

    /// `frame` grown by the room: the box the drawing takes.
    pub(crate) fn around(&self, (x, y, w, h): Xywh) -> Xywh {
        (x - self.left, y - self.top, (self.left + w + self.right).max(0.0), (self.top + h + self.bottom).max(0.0))
    }
}

/// The element that places a drawing: its `wp:inline` (§20.4.2.8) or its
/// `wp:anchor` (§20.4.2.3).
fn holder(drawing: &ooxml_wml::types::CTDrawing) -> Option<&ooxml_xml::RawXmlElement> {
    drawing.extra_children.iter().find_map(|c| match &c.node {
        ooxml_xml::RawXmlNode::Element(e) if matches!(xml_local_name(&e.name), "inline" | "anchor") => Some(e),
        _ => None,
    })
}

/// Resolved wrap data for one floating object. Distances are in px; the
/// polygon (if any) is already mapped to absolute object-box-relative px
/// offsets (origin = object upper-left), ready to translate by the object's
/// resolved page position.
#[derive(Clone)]
pub(crate) struct WrapInfo {
    pub(crate) mode: WrapMode,
    pub(crate) wrap_text: WrapTextSide,
    /// What the object keeps text out of beyond its frame, before its
    /// distances. None when it wraps by a polygon, which is the outline the
    /// file gives: `effectExtent` is for the other wrap types (§20.4.2.6).
    pub(crate) room: Room,
    pub(crate) dist_t: f64,
    pub(crate) dist_b: f64,
    pub(crate) dist_l: f64,
    pub(crate) dist_r: f64,
}

impl WrapInfo {
    /// Default for an anchor with no recognised wrap child: behave as wrapNone.
    fn none() -> Self {
        WrapInfo {
            mode: WrapMode::None,
            wrap_text: WrapTextSide::BothSides,
            room: Room::default(),
            dist_t: 0.0, dist_b: 0.0, dist_l: 0.0, dist_r: 0.0,
        }
    }
}

pub(crate) fn is_layout_control(c: char) -> bool {
    matches!(c, '\n' | '\r' | crate::wml::linebreak::PAGE_BREAK_CHAR | crate::wml::linebreak::COLUMN_BREAK_CHAR)
}

/// Where an anchored drawing is placed and how it wraps text: its frame is
/// `size` px big and turns by `turn`.
///
/// Declared, not measured in Word: its position (`wp:positionH` and
/// `wp:positionV`, an offset or a `wp:align`, §20.4.2.10, §20.4.2.11) places
/// its frame, not its room.
pub(crate) fn parse_anchor(drawing: &ooxml_wml::types::CTDrawing, size: (f64, f64), turn: Transform) -> Anchor {
    let mut anchor = Anchor {
        width_px: size.0,
        height_px: size.1,
        pos_h: AnchorPos::Offset(0.0),
        pos_v: AnchorPos::Offset(0.0),
        h_relative_from: AnchorHRelFrom::Column,
        v_relative_from: AnchorVRelFrom::Paragraph,
        behind_text: false,
        wrap: WrapInfo::none(),
        text_after: 0,
    };

    for child in &drawing.extra_children {
        let ooxml_xml::RawXmlNode::Element(ref elem) = child.node else { continue };
        if xml_local_name(&elem.name) != "anchor" { continue; }

        for (a, v) in &elem.attributes {
            if xml_local_name(a) == "behindDoc" && (v == "1" || v == "true") {
                anchor.behind_text = true;
            }
        }
        // §20.4.2.3: the anchor's own distances, which apply to every side
        // its wrap element does not set. Word writes them here (typically
        // 0.125" left and right) with a bare <wp:wrapSquare/>.
        let anchor_dist = |key: &str| raw_attr(elem, key).and_then(|v| v.parse::<i64>().ok()).map(emu_to_px).unwrap_or(0.0);
        let anchor_dists = (anchor_dist("distL"), anchor_dist("distT"), anchor_dist("distR"), anchor_dist("distB"));

        for inner in &elem.children {
            let ooxml_xml::RawXmlNode::Element(ref ie) = inner else { continue };
            match xml_local_name(&ie.name) {
                "positionH" => {
                    for (a, v) in &ie.attributes {
                        if xml_local_name(a) == "relativeFrom" {
                            // §20.4.3.4 ST_RelFromH, every value. An
                            // unrecognised one reads as `column`.
                            anchor.h_relative_from = match v.as_str() {
                                "page" => AnchorHRelFrom::Page,
                                "margin" => AnchorHRelFrom::Margin,
                                "leftMargin" => AnchorHRelFrom::LeftMargin,
                                "rightMargin" => AnchorHRelFrom::RightMargin,
                                "insideMargin" => AnchorHRelFrom::InsideMargin,
                                "outsideMargin" => AnchorHRelFrom::OutsideMargin,
                                "character" => AnchorHRelFrom::Character,
                                _ => AnchorHRelFrom::Column,
                            };
                        }
                    }
                    anchor.pos_h = parse_pos_child(ie);
                }
                "positionV" => {
                    for (a, v) in &ie.attributes {
                        if xml_local_name(a) == "relativeFrom" {
                            // §20.4.3.5 ST_RelFromV, every value. An
                            // unrecognised one reads as `paragraph`.
                            anchor.v_relative_from = match v.as_str() {
                                "page" => AnchorVRelFrom::Page,
                                "margin" => AnchorVRelFrom::Margin,
                                "topMargin" => AnchorVRelFrom::TopMargin,
                                "bottomMargin" => AnchorVRelFrom::BottomMargin,
                                "insideMargin" => AnchorVRelFrom::InsideMargin,
                                "outsideMargin" => AnchorVRelFrom::OutsideMargin,
                                "line" => AnchorVRelFrom::Line,
                                _ => AnchorVRelFrom::Paragraph,
                            };
                        }
                    }
                    anchor.pos_v = parse_pos_child(ie);
                }
                "wrapNone" => {
                    anchor.wrap = WrapInfo { mode: WrapMode::None, ..WrapInfo::none() };
                }
                "wrapSquare" | "wrapTight" | "wrapThrough" | "wrapTopAndBottom" => {
                    anchor.wrap = parse_wrap_child(ie, size, turn, Room::of(drawing, size, turn), anchor_dists);
                }
                _ => {}
            }
        }
        break;
    }
    anchor
}

/// The image key a SmartArt diagram is laid out under until diagrams are
/// drawn: it names no picture, so it paints as the missing-picture placeholder.
pub(crate) const UNDRAWN_DIAGRAM_KEY: &str = "\u{0}diagram";

/// The elements named `name` in a drawing's `wp:anchor` (`anchored`) or its
/// `wp:inline` that the drawing draws as itself, at its own extent. A Word
/// shape (`wps:wsp`, §20.4.2.42) is not looked into: a picture there is the
/// shape's fill, which the shape's own paint draws inside its silhouette, and
/// a picture, chart or diagram in its text box's content (`w:txbxContent`,
/// §20.4.2.38) is the box's story's, which draws it in its paragraphs. Nor is
/// a group (`wpg:wgp`, §20.4.2.39) or a canvas (`wpc:wpc`, §20.4.2.41): each
/// draws what it holds, where that stands in it ([`group_members`]). Taken here
/// as well, each was drawn a second time, stretched over the whole drawing.
fn own_elements<'a>(drawing: &'a ooxml_wml::types::CTDrawing, anchored: bool, name: &str) -> Vec<&'a ooxml_xml::RawXmlElement> {
    fn collect<'a>(e: &'a ooxml_xml::RawXmlElement, name: &str, out: &mut Vec<&'a ooxml_xml::RawXmlElement>) {
        let local = xml_local_name(&e.name);
        if matches!(local, "wsp" | "wgp" | "wpc") {
            return;
        }
        if local == name {
            out.push(e);
        }
        for c in &e.children {
            if let ooxml_xml::RawXmlNode::Element(ce) = c {
                collect(ce, name, out);
            }
        }
    }
    let frame = if anchored { "anchor" } else { "inline" };
    let mut out = Vec::new();
    for c in &drawing.extra_children {
        match &c.node {
            ooxml_xml::RawXmlNode::Element(e) if xml_local_name(&e.name) == frame => collect(e, name, &mut out),
            _ => {}
        }
    }
    out
}

/// Whether a drawing is a SmartArt diagram.
pub(crate) fn is_diagram(drawing: &ooxml_wml::types::CTDrawing) -> bool {
    own_elements(drawing, is_anchored(drawing), "graphicData").into_iter().any(holds_diagram)
}

/// Whether an `a:graphicData` holds a SmartArt diagram: it has the diagram
/// URI (§21.4).
fn holds_diagram(graphic_data: &ooxml_xml::RawXmlElement) -> bool {
    raw_attr(graphic_data, "uri").is_some_and(|u| u.ends_with("/drawingml/2006/diagram"))
}

/// The pictures a drawing draws as itself ([`own_elements`]): the `r:embed`
/// of each `a:blip` (§20.1.8.13).
pub(crate) fn own_picture_rel_ids(drawing: &ooxml_wml::types::CTDrawing, anchored: bool) -> Vec<&str> {
    own_elements(drawing, anchored, "blip").into_iter().filter_map(|e| raw_attr(e, "embed")).collect()
}

/// The charts a drawing draws as itself ([`own_elements`]): the `r:id` of
/// each `c:chart` (§21.2.2.26).
pub(crate) fn own_chart_rel_ids(drawing: &ooxml_wml::types::CTDrawing) -> Vec<&str> {
    own_elements(drawing, is_anchored(drawing), "chart").into_iter().filter_map(|e| raw_attr(e, "id")).collect()
}

/// Whether a drawing is anchored (`wp:anchor`) rather than inline.
pub(crate) fn is_anchored(drawing: &ooxml_wml::types::CTDrawing) -> bool {
    drawing.extra_children.iter().any(|c| matches!(&c.node, ooxml_xml::RawXmlNode::Element(e) if xml_local_name(&e.name) == "anchor"))
}

/// Whether a DrawingML object is hidden: present in the document but not
/// displayed (`wp:docPr@hidden`, §20.4.2.5). Word hides it; so does layout.
pub(crate) fn drawing_is_hidden(drawing: &ooxml_wml::types::CTDrawing) -> bool {
    drawing.extra_children.iter().any(|child| {
        let ooxml_xml::RawXmlNode::Element(ref elem) = child.node else { return false };
        matches!(xml_local_name(&elem.name), "inline" | "anchor")
            && elem.children.iter().any(|c| match c {
                ooxml_xml::RawXmlNode::Element(e) if xml_local_name(&e.name) == "docPr" => {
                    raw_attr(e, "hidden").is_some_and(crate::on_off)
                }
                _ => false,
            })
    })
}

/// Whether a VML picture's shape is hidden: `visibility:hidden` in its CSS
/// `style`, a property every VML shape element defines (Part 4 §19.1.2, e.g.
/// §19.1.2.1).
pub(crate) fn pict_is_hidden(pict: &ooxml_wml::types::CTPicture) -> bool {
    pict.extra_children.iter().any(|child| {
        let ooxml_xml::RawXmlNode::Element(ref elem) = child.node else { return false };
        matches!(xml_local_name(&elem.name), "shape" | "rect" | "roundrect" | "oval" | "group" | "line")
            && vml_style_value(elem, "visibility") == Some("hidden")
    })
}

/// Parse a wrapSquare/wrapTight/wrapThrough/wrapTopAndBottom element into
/// `WrapInfo`. `size` is the object's frame, needed to map the 21600-relative
/// wrapPolygon coords (§20.4.2.16) into px offsets from the object's
/// upper-left corner, and `room` its room. `anchor_dists` (left, top, right,
/// bottom px) are the anchor's distances, used for each side the wrap element
/// does not set.
///
/// Deviation, declared: an object that turns by `turn` with tight or through
/// wrapping (§20.4.2.19, §20.4.2.18) wraps the box of its room, as with square
/// wrapping; its polygon is not turned with it, as whether Word turns it is
/// not measured.
fn parse_wrap_child(
    elem: &ooxml_xml::RawXmlElement,
    size: (f64, f64),
    turn: Transform,
    room: Room,
    anchor_dists: (f64, f64, f64, f64),
) -> WrapInfo {
    let local = xml_local_name(&elem.name);

    // §20.4.2: distT/distB/distL/distR are EMU attributes on the wrap element.
    let (mut dist_l, mut dist_t, mut dist_r, mut dist_b) = anchor_dists;
    let mut wrap_text = WrapTextSide::BothSides;
    for (a, v) in &elem.attributes {
        match xml_local_name(a) {
            "distT" => dist_t = v.parse::<i64>().map(emu_to_px).unwrap_or(0.0),
            "distB" => dist_b = v.parse::<i64>().map(emu_to_px).unwrap_or(0.0),
            "distL" => dist_l = v.parse::<i64>().map(emu_to_px).unwrap_or(0.0),
            "distR" => dist_r = v.parse::<i64>().map(emu_to_px).unwrap_or(0.0),
            "wrapText" => {
                wrap_text = match v.as_str() {
                    "left" => WrapTextSide::Left,
                    "right" => WrapTextSide::Right,
                    "largest" => WrapTextSide::Largest,
                    _ => WrapTextSide::BothSides,
                };
            }
            _ => {}
        }
    }

    let mode = match local {
        "wrapTopAndBottom" => WrapMode::TopAndBottom,
        "wrapTight" | "wrapThrough" if !turn.rotates() => {
            let polygon = parse_wrap_polygon(elem, size.0, size.1);
            WrapMode::Polygon { polygon }
        }
        // wrapSquare (and any unexpected value) → rectangle exclusion.
        _ => WrapMode::Square,
    };
    let room = if matches!(mode, WrapMode::Polygon { polygon: Some(_) }) { Room::default() } else { room };

    WrapInfo { mode, wrap_text, room, dist_t, dist_b, dist_l, dist_r }
}

/// §20.4.2.16 CT_WrapPath — parse `<wp:wrapPolygon>` into a closed vertex ring
/// in px, relative to the object's upper-left corner. Polygon coords are in a
/// 21600-based fraction of the object box (matching VML), so each coordinate
/// maps as `px = (coord / 21600) * object_dimension`. Returns None when the
/// polygon is missing or degenerate (< 3 points) — caller falls back to Square.
fn parse_wrap_polygon(wrap_elem: &ooxml_xml::RawXmlElement, obj_w_px: f64, obj_h_px: f64)
    -> Option<Vec<(f64, f64)>>
{
    const VML_UNITS: f64 = 21600.0;
    let poly_elem = wrap_elem.children.iter().find_map(|n| {
        if let ooxml_xml::RawXmlNode::Element(ref e) = n {
            if xml_local_name(&e.name) == "wrapPolygon" { return Some(e); }
        }
        None
    })?;

    let map_pt = |e: &ooxml_xml::RawXmlElement| -> Option<(f64, f64)> {
        let mut x = None;
        let mut y = None;
        for (a, v) in &e.attributes {
            match xml_local_name(a) {
                "x" => x = v.parse::<f64>().ok(),
                "y" => y = v.parse::<f64>().ok(),
                _ => {}
            }
        }
        Some((x? / VML_UNITS * obj_w_px, y? / VML_UNITS * obj_h_px))
    };

    let mut points: Vec<(f64, f64)> = Vec::new();
    for n in &poly_elem.children {
        let ooxml_xml::RawXmlNode::Element(ref e) = n else { continue };
        match xml_local_name(&e.name) {
            "start" | "lineTo" => {
                if let Some(p) = map_pt(e) { points.push(p); }
            }
            _ => {}
        }
    }

    // Drop an explicit closing vertex if it duplicates the start; the ring is
    // treated as implicitly closed downstream.
    if points.len() >= 2 && points.first() == points.last() {
        points.pop();
    }
    if points.len() < 3 { return None; }
    Some(points)
}

fn parse_pos_child(parent: &ooxml_xml::RawXmlElement) -> AnchorPos {
    for ch in &parent.children {
        let ooxml_xml::RawXmlNode::Element(ref pe) = ch else { continue };
        match xml_local_name(&pe.name) {
            "posOffset" => {
                if let Some(ooxml_xml::RawXmlNode::Text(t)) = pe.children.first() {
                    if let Ok(emu) = t.trim().parse::<i64>() {
                        return AnchorPos::Offset(emu_to_px(emu));
                    }
                }
            }
            "align" => {
                if let Some(ooxml_xml::RawXmlNode::Text(t)) = pe.children.first() {
                    // §20.4.3.1 ST_AlignH and §20.4.3.2 ST_AlignV share this
                    // element; which axis the parent is decides whether
                    // `left`/`right` or `top`/`bottom` is the meaningful pair,
                    // and `inside`/`outside` mean the binding edge on either.
                    return AnchorPos::Align(match t.trim() {
                        "center" => AnchorAlign::Center,
                        "right" => AnchorAlign::Right,
                        "inside" => AnchorAlign::Inside,
                        "outside" => AnchorAlign::Outside,
                        "top" => AnchorAlign::Top,
                        "bottom" => AnchorAlign::Bottom,
                        _ => AnchorAlign::Left,
                    });
                }
            }
            _ => {}
        }
    }
    AnchorPos::Offset(0.0)
}

/// What a text box holds, or a Word shape, group or canvas drawn as one.
#[derive(Clone)]
pub(crate) enum BoxContent {
    /// Its story (`w:txbxContent`, §20.4.2.38).
    Story(CTTxbxContent),
    /// What a drawing group (`wpg:wgp`, §20.4.2.39) or a drawing canvas
    /// (`wpc:wpc`, §20.4.2.41) holds, in document order, which is the order it
    /// paints in.
    Group(Vec<GroupMember>),
}

/// One drawing of a group or a canvas, or of a group nested in it, where it is
/// drawn: its frame in px from the corner of the outermost one's box, before
/// it turns, and how it turns there, by itself and by every group around it
/// ([`GroupTransform::place`]).
#[derive(Clone)]
pub(crate) enum GroupMember {
    /// A shape, with the story of its text box when it has one.
    Shape { at: Xywh, frame: Box<TextBoxFrame>, content: Option<BoxContent> },
    /// A picture, or a chart under its `chart::` key.
    Picture(AnchoredImageLayout),
}

/// A Word shape, a drawing group or canvas, or a legacy text box as read from
/// its drawing: a text box whose content may be absent, for a shape that holds
/// no text.
pub(crate) struct ExtractedTextBox {
    /// What the box holds; `None` for a shape with no text box, or one that
    /// continues a linked story (`wps:linkedTxbx`, §20.4.2.34), which lays
    /// out none of its own.
    pub(crate) content: Option<BoxContent>,
    pub(crate) is_anchored: bool,
    /// The box's width and height, px: its drawing's `wp:extent`
    /// (§20.4.2.7), or 200 by 100 px when it has none.
    pub(crate) size: (f64, f64),
    pub(crate) frame: TextBoxFrame,
}

/// Where a text box's content sits between its top and bottom margins
/// (`bodyPr@anchor`, ST_TextAnchoringType §20.1.10.60; VML `v-text-anchor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextBoxAnchor {
    Top,
    Center,
    Bottom,
}

/// A text box's inner margins, px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Insets {
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
}

impl Insets {
    /// 0.1 inch left and right, 0.05 inch top and bottom: the default of both
    /// DrawingML (`bodyPr` lIns/tIns/rIns/bIns, §20.4.2.22, §21.1.2.1.1) and VML
    /// (`v:textbox@inset`, Part 4 §19.1.2.22).
    pub(crate) fn default_px() -> Self {
        Insets { left: emu_to_px(91_440), top: emu_to_px(45_720), right: emu_to_px(91_440), bottom: emu_to_px(45_720) }
    }
}

/// How a text box is drawn around its content: its silhouette, fill,
/// outline and the shadow it casts, inner margins, the content's vertical
/// position, and how the box and its text turn. One value, carried whole
/// from the markup to the paint.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextBoxFrame {
    /// Its silhouette, fill, outline and shadow, the shared DrawingML shape
    /// model's; a VML box has no silhouette, a solid fill and a solid line.
    pub(crate) paint: ShapePaint,
    pub(crate) insets: Insets,
    pub(crate) anchor: TextBoxAnchor,
    /// The colour of text that sets none of its own: a shape style's
    /// `fontRef` colour (§20.1.4.1.17), white on Word's coloured shapes.
    /// `None` keeps the document's default text colour.
    pub(crate) text_color: Option<String>,
    /// How the box, its fill and outline, turns on its frame (`a:xfrm`,
    /// §20.1.7.6).
    pub(crate) transform: Transform,
    /// How its text turns on the same frame: with the box, never mirrored
    /// ([`Transform::text`]).
    pub(crate) text_transform: Transform,
}

impl Default for TextBoxFrame {
    fn default() -> Self {
        TextBoxFrame {
            paint: ShapePaint::default(),
            insets: Insets::default_px(),
            anchor: TextBoxAnchor::Top,
            text_color: None,
            transform: Transform::default(),
            text_transform: Transform::default(),
        }
    }
}

impl TextBoxFrame {
    /// The colour the box's automatic text is read against
    /// (`resolve_auto_text_colour`): its solid fill, or its gradient's first
    /// stop. Declared: a gradient counts as that one colour, and a pattern
    /// or picture fill as none, whatever shows through it.
    pub(crate) fn backdrop(&self) -> Option<&str> {
        match &self.paint.fill {
            Some(ShapeFill::Solid(c)) => Some(c),
            Some(ShapeFill::Gradient { stops, .. }) => stops.first().map(|(_, c)| c.as_str()),
            Some(ShapeFill::Pattern { .. } | ShapeFill::Picture(_)) | None => None,
        }
    }
}

#[cfg(test)]
impl TextBoxFrame {
    /// Serialize every field into the oracle ITEM stream. The exhaustive
    /// destructure fails to compile when a field is added and not emitted.
    pub(crate) fn dump_into(&self, out: &mut String) {
        use crate::engine::shape::{LineEnds, PictureFill};
        use std::fmt::Write;
        let TextBoxFrame { paint, insets, anchor, text_color, transform, text_transform } = self;
        let ShapePaint { geometry, faces, unknown_preset, fill, outline, ends, shadow } = paint;
        let Insets { left, top, right, bottom } = insets;
        let fill_token = match fill {
            None => "-".to_string(),
            Some(ShapeFill::Solid(c)) => c.clone(),
            Some(ShapeFill::Gradient { stops, angle_deg }) => format!("grad{angle_deg}{stops:?}"),
            Some(ShapeFill::Pattern { prst, fg, bg }) => format!("patt{prst}:{fg}/{bg}"),
            Some(ShapeFill::Picture(PictureFill { key, crop, alpha })) => format!("pic{key}{crop:?}a{alpha}"),
        };
        let (border, border_width_px) = outline.as_ref().map_or(("-", 0.0), |o| (o.color.as_str(), o.width_px));
        let _ = write!(out, "fill{fill_token} border{border}/{border_width_px:.2} ins{left:.2},{top:.2},{right:.2},{bottom:.2} anc{anchor:?}");
        // Written only when set, so frames without one dump as before. The
        // silhouette only when something is drawn on it: a box with neither
        // fill nor outline draws nothing, whatever its geometry.
        if let Some(dash) = outline.as_ref().and_then(|o| o.dash.as_ref()) {
            let _ = write!(out, " dash{dash:?}");
        }
        let LineEnds { head, tail } = ends;
        if head.is_some() || tail.is_some() {
            let _ = write!(out, " ends{}{}", u8::from(head.is_some()), u8::from(tail.is_some()));
        }
        if fill.is_some() || outline.is_some() {
            if let Some(g) = geometry {
                let _ = write!(out, " geom{}", g.len());
            }
            if let Some(f) = faces {
                let _ = write!(out, " faces{}", f.len());
            }
            if let Some(name) = unknown_preset {
                let _ = write!(out, " unknown{name}");
            }
        }
        if let Some(c) = text_color {
            let _ = write!(out, " text{c}");
        }
        if let Some(s) = shadow {
            let _ = write!(out, " shadow{s:?}");
        }
        for (name, turn) in [("turn", transform), ("textturn", text_transform)] {
            if *turn != Transform::default() {
                let _ = write!(out, " {name}{}{}{}", turn.angle(), if turn.flip_h { "h" } else { "" }, if turn.flip_v { "v" } else { "" });
            }
        }
    }
}

/// The Word shape, group or canvas a drawing holds (`wp:inline` or
/// `wp:anchor` → `a:graphic` → `a:graphicData` → `wps:wsp`, §20.4.2.42,
/// `wpg:wgp`, §20.4.2.39, or `wpc:wpc`, §20.4.2.41), a shape with or without a
/// text box: drawn as a text box whose content may be absent, so it is placed,
/// wraps text, takes its space in a line and paints as one.
pub(crate) fn extract_drawing_shape(
    drawing: &ooxml_wml::types::CTDrawing,
    theme: &ThemeFonts,
) -> Option<ExtractedTextBox> {
    let (cx, cy) = drawing.extent_emu().unwrap_or((200 * 9525, 100 * 9525));
    let size = (emu_to_px(cx), emu_to_px(cy));
    let data = ["graphic", "graphicData"].iter().try_fold(holder(drawing)?, |e, name| child(e, name))?;
    let (content, frame) = if let Some(wsp) = child(data, "wsp") {
        (find_txbx_content_in(wsp).map(BoxContent::Story), wsp_frame(wsp, theme, None, None, size))
    } else {
        let root = child(data, "wgp").or_else(|| child(data, "wpc"))?;
        let (members, transform) = group_members(root, theme, (cx, cy));
        // The members stand where the group's turn puts them already, so the
        // turn here only gives the box the group takes.
        let frame = TextBoxFrame { paint: canvas_paint(root, theme, size), transform, ..TextBoxFrame::default() };
        (Some(BoxContent::Group(members)), frame)
    };
    Some(ExtractedTextBox { content, is_anchored: is_anchored(drawing), size, frame })
}

/// How a drawing canvas (`wpc:wpc`, §20.4.2.41) `size` px big is drawn around
/// what it holds: filled as its background says (`wpc:bg`, §20.4.2.21) and
/// outlined as its border says (`wpc:whole`, §20.4.2.40), on the rectangle of
/// its frame, as a shape with the same fill and line and no geometry is. A
/// group has neither element and draws nothing of its own.
///
/// Deviations, declared, none measured in Word:
/// - The background covers the whole extent, and the border is centred on its
///   edge and drawn over what the canvas holds.
/// - A canvas casts one outer shadow, that of its `wpc:whole`, or of its
///   `wpc:bg` when that has no effects; one with neither fill nor border casts
///   none. Other effects are not drawn.
fn canvas_paint(canvas: &ooxml_xml::RawXmlElement, theme: &ThemeFonts, size: (f64, f64)) -> ShapePaint {
    // The two elements hold between them what shape properties do. The last
    // effects of several are the ones read.
    let parts = ["bg", "whole"].iter().filter_map(|name| child(canvas, name));
    let sp_pr = ooxml_xml::RawXmlElement {
        name: "wps:spPr".to_owned(),
        attributes: Vec::new(),
        children: parts.flat_map(|e| e.children.iter().cloned()).collect(),
        self_closing: false,
    };
    let (sp_pr, _) = typed_sp_pr(&sp_pr, None);
    sp_pr.map_or_else(ShapePaint::default, |sp_pr| {
        ShapePaint::of(&sp_pr, None, None, size, None, Transform::default(), &|v| scheme_hex(theme, v))
    })
}

/// What a drawing group (`wpg:wgp`, §20.4.2.39) or a drawing canvas
/// (`wpc:wpc`, §20.4.2.41) with the `wp:extent` `extent` (EMU) holds, the
/// members of the groups nested in it among them, each where the groups put
/// it; and how the root's own box turns.
///
/// A group's size is its drawing's `wp:extent` (§20.4.2.7), and its place the
/// drawing's: its child space is laid onto that, not onto the box of its own
/// `a:xfrm` (`a:off`, `a:ext`), and the room it takes is that of the extent as
/// the `a:xfrm` turns it. MEASURED IN WORD for the room, in a line and for
/// wrapping; that a group draws at the size it takes follows from it.
///
/// A canvas has no `a:xfrm`: it never turns, and its child space is its own
/// extent from 0, so what it holds stands at its own size from its corner.
///
/// Deviations, declared, none measured in Word:
/// - A member that reaches out of the canvas is drawn whole, as it is out of a
///   group, not cut at the canvas's edge. That it takes no room there is
///   measured.
/// - A group's scale applies to the frames it holds only. Line widths, text
///   and text margins keep their own size.
/// - A member whose transform gives no box is not drawn.
/// - A group's effects (`a:effectLst` in its `wpg:grpSpPr`) are not drawn.
/// - Ink (`wpg:contentPart`, `w14:contentPart` in a canvas) is not drawn; a
///   picture in its markup compatibility fallback is. A SmartArt diagram is
///   its placeholder, as outside a group.
fn group_members(root: &ooxml_xml::RawXmlElement, theme: &ThemeFonts, extent: (i64, i64)) -> (Vec<GroupMember>, Transform) {
    let props = child(root, "grpSpPr");
    let (own, turn) = props.and_then(xfrm_of).unzip();
    let frame = EmuBox { off_x: 0, off_y: 0, ext_cx: extent.0, ext_cy: extent.1 };
    let turn = turn.unwrap_or_default();
    let mut members = Vec::new();
    let place = GroupTransform::IDENTITY.inside(frame, child_space(props, own.unwrap_or(frame)), turn);
    if let Some(place) = place {
        collect_members(root, place, props.and_then(fill_of), theme, &mut members);
    }
    (members, turn)
}

/// Add to `out` what `group` holds, in document order, put where `place` puts
/// its child space. `fill` is the fill its members take for `a:grpFill`
/// (§20.1.8.35).
///
/// Deviation, declared: a group's gradient or picture fill spans each member
/// that takes it, not the group.
fn collect_members<'a>(
    group: &'a ooxml_xml::RawXmlElement,
    place: GroupTransform,
    fill: Option<&'a ooxml_xml::RawXmlElement>,
    theme: &ThemeFonts,
    out: &mut Vec<GroupMember>,
) {
    let elements = group.children.iter().filter_map(|c| match c {
        ooxml_xml::RawXmlNode::Element(e) => Some(e),
        _ => None,
    });
    let picture = |(x, y, width_px, height_px): Xywh, rel_id: String, style| {
        GroupMember::Picture(AnchoredImageLayout { rel_id, x, y, width_px, height_px, behind_text: false, anchor_para: None, style })
    };
    for e in elements.filter(|e| !member_is_hidden(e)) {
        match xml_local_name(&e.name) {
            // A group in a group is a `wpg:grpSp`, one in a canvas a `wpg:wgp`.
            "grpSp" | "wgp" => {
                let props = child(e, "grpSpPr");
                let Some((frame, turn)) = props.and_then(xfrm_of) else { continue };
                let Some(place) = place.inside(frame, child_space(props, frame), turn) else { continue };
                let fill = match props.and_then(fill_of) {
                    Some(own) if xml_local_name(&own.name) == "grpFill" => fill,
                    own => own,
                };
                collect_members(e, place, fill, theme, out);
            }
            "wsp" => {
                let Some((b, own)) = child(e, "spPr").and_then(xfrm_of) else { continue };
                let (at, turn) = place.place(b, own);
                let frame = Box::new(wsp_frame(e, theme, Some(turn), fill, (at.2, at.3)));
                out.push(GroupMember::Shape { at, frame, content: find_txbx_content_in(e).map(BoxContent::Story) });
            }
            "pic" => {
                let Some((b, own)) = child(e, "spPr").and_then(xfrm_of) else { continue };
                let blip = child(e, "blipFill").and_then(|f| child(f, "blip"));
                let Some(key) = blip.and_then(|b| raw_attr(b, "embed")) else { continue };
                let (at, turn) = place.place(b, own);
                out.push(picture(at, key.to_string(), pic_style(e, Some(turn), theme)));
            }
            "graphicFrame" => {
                let data = ["graphic", "graphicData"].iter().try_fold(e, |e, name| child(e, name));
                let (Some((b, own)), Some(data)) = (xfrm_of(e), data) else { continue };
                let key = match child(data, "chart").and_then(|c| raw_attr(c, "id")) {
                    Some(id) => format!("chart::{id}"),
                    None if holds_diagram(data) => UNDRAWN_DIAGRAM_KEY.to_owned(),
                    None => continue,
                };
                // Deviation, declared: a chart never mirrors. A flip moves it
                // with the group, and turns it half round when it is vertical,
                // as it does text, and as on a slide.
                let (at, turn) = place.place(b, own);
                let turn = turn.text(None, false);
                out.push(picture(at, key, PictureStyle::of(ImageCrop::default(), None, None, None, turn, None, None)));
            }
            _ => {}
        }
    }
}

/// Whether a group's member is hidden: its own non-visual properties say so
/// (`cNvPr@hidden`, §20.1.2.2.8; a picture's are in its `pic:nvPicPr`).
/// Declared: as for a whole drawing (`wp:docPr@hidden`), and not measured.
fn member_is_hidden(member: &ooxml_xml::RawXmlElement) -> bool {
    let holder = child(member, "nvPicPr").unwrap_or(member);
    child(holder, "cNvPr").and_then(|p| raw_attr(p, "hidden")).is_some_and(crate::on_off)
}

/// The box and the turn of the `xfrm` in `props`: the `a:xfrm` of shape or
/// group properties (§20.1.7.6, §20.1.7.5), or the `wpg:xfrm` of a graphic
/// frame. `None` without an `a:off` and an `a:ext`.
fn xfrm_of(props: &ooxml_xml::RawXmlElement) -> Option<(EmuBox, Transform)> {
    let xfrm = child(props, "xfrm")?;
    let ((off_x, off_y), (ext_cx, ext_cy)) = (emu_pair(child(xfrm, "off")?, "x", "y"), emu_pair(child(xfrm, "ext")?, "cx", "cy"));
    Some((EmuBox { off_x, off_y, ext_cx, ext_cy }, Transform::from_attrs(|name| raw_attr(xfrm, name))))
}

/// Two EMU attributes of `e`, an absent or unreadable one 0.
fn emu_pair(e: &ooxml_xml::RawXmlElement, a: &str, b: &str) -> (i64, i64) {
    let emu = |name| raw_attr(e, name).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    (emu(a), emu(b))
}

/// The child space of a group with the properties `props` and the box
/// `frame` (`a:chOff`, `a:chExt`, §20.1.7.5).
///
/// Deviation, declared: the schema makes both optional and the specification
/// says nothing of a group without them, nor of a child space empty on an
/// axis, as that of a group of level lines is. The first has a child space
/// the size of its box that starts at 0, which is how the one producer seen
/// to leave them out places its members; the second keeps the box's size on
/// that axis, so nothing scales there. Not measured in Word.
fn child_space(props: Option<&ooxml_xml::RawXmlElement>, frame: EmuBox) -> EmuBox {
    let xfrm = props.and_then(|p| child(p, "xfrm"));
    let pair = |name, a, b| xfrm.and_then(|x| child(x, name)).map_or((0, 0), |e| emu_pair(e, a, b));
    let ((off_x, off_y), (cx, cy)) = (pair("chOff", "x", "y"), pair("chExt", "cx", "cy"));
    let size = |child: i64, own: i64| if child > 0 { child } else { own.max(1) };
    EmuBox { off_x, off_y, ext_cx: size(cx, frame.ext_cx), ext_cy: size(cy, frame.ext_cy) }
}

/// The fill element of a group's properties (§20.1.8), if it has one.
fn fill_of(props: &ooxml_xml::RawXmlElement) -> Option<&ooxml_xml::RawXmlElement> {
    ["noFill", "solidFill", "gradFill", "blipFill", "pattFill", "grpFill"].iter().find_map(|name| child(props, name))
}

/// The frame of a Word 2010 shape (`wps:wsp`) `size` px big: its silhouette,
/// fill, outline and shadow from its shape properties (`wps:spPr`), and what
/// they leave out from the theme's styles its own style (`wps:style`) names,
/// read by the shared [`ShapePaint::of`]; the colour of its text from the
/// style's font reference (§20.1.4.1.17); and its margins and vertical
/// position from its `bodyPr`. It turns by `turn`, or by its own `spPr`
/// transform (`a:xfrm`, §20.1.7.6) alone when `None`, its text further by the
/// `bodyPr` (`rot` and `upright`, §21.1.2.1.1), as [`Transform::text`] reads
/// them. `group_fill` is the fill of the group it is in, for an `a:grpFill`.
/// Shape properties that do not parse give it no silhouette, fill, outline,
/// shadow or turn of its own; absent ones leave it what its style gives.
///
/// Deviations, declared:
/// - What the theme's styles give a shape (its line, gradient and shadow)
///   follows the specification and is not measured in Word.
/// - A style that lacks one of the four references the schema requires
///   (§20.1.2.2.37) is not read at all.
/// - A shape with neither a fill nor an outline casts no shadow, where Word
///   shadows the text of a shape that is only text.
/// - Text in a shape that is not a rectangle is laid out in the frame inside
///   its margins, not in the preset's text rectangle (§20.1.9.22).
/// - `bodyPr` autofit is not applied: Word stores the grown size in the
///   extent when it saves.
fn wsp_frame(
    wsp: &ooxml_xml::RawXmlElement,
    theme: &ThemeFonts,
    turn: Option<Transform>,
    group_fill: Option<&ooxml_xml::RawXmlElement>,
    size: (f64, f64),
) -> TextBoxFrame {
    let (sp_pr, custgeom) = match child(wsp, "spPr") {
        Some(sp_pr) => typed_sp_pr(sp_pr, group_fill),
        None => (Some(CTShapeProperties::default()), None),
    };
    let transform = turn.unwrap_or_else(|| Transform::of_xfrm(sp_pr.as_ref().and_then(|sp| sp.transform.as_deref())));
    let body = child(wsp, "bodyPr");
    let body_rot = body.and_then(|b| raw_attr(b, "rot")).and_then(|v| v.trim().parse().ok());
    let upright = body.and_then(|b| raw_attr(b, "upright")).is_some_and(|v| matches!(v.trim(), "1" | "true"));
    let mut frame = TextBoxFrame { transform, text_transform: transform.text(body_rot, upright), ..TextBoxFrame::default() };
    let style = child(wsp, "style").and_then(|st| st.parse_as::<ShapeStyle>().ok());
    let scheme = |v: &STSchemeColorVal| scheme_hex(theme, v);
    if let Some(sp_pr) = &sp_pr {
        frame.paint = ShapePaint::of(sp_pr, style.as_ref(), theme.format_scheme.as_deref(), size, custgeom.as_deref(), transform, &scheme);
    }
    // Text colour from the style's font reference, whatever the geometry.
    frame.text_color = style.as_ref().and_then(|st| color_css(st.font_ref.color_choice.as_deref(), &scheme));

    if let Some(body) = body {
        let emu = |name: &str, default: f64| {
            raw_attr(body, name).and_then(|v| v.parse::<i64>().ok()).map_or(default, emu_to_px)
        };
        let d = Insets::default_px();
        frame.insets = Insets {
            left: emu("lIns", d.left),
            top: emu("tIns", d.top),
            right: emu("rIns", d.right),
            bottom: emu("bIns", d.bottom),
        };
        // `just` and `dist` spread lines vertically; they are drawn centred.
        frame.anchor = match raw_attr(body, "anchor") {
            Some("ctr" | "just" | "dist") => TextBoxAnchor::Center,
            Some("b") => TextBoxAnchor::Bottom,
            _ => TextBoxAnchor::Top,
        };
    }
    frame
}

/// A Word shape's or picture's shape properties (`wps:spPr`, `pic:spPr`:
/// `a:CT_ShapeProperties`, §20.1.2.2.35) as the typed DrawingML the shared
/// shape model reads, and its `a:custGeom` (§20.1.9.8) as markup. The typed
/// parser rejects a `custGeom`'s path points, so the `custGeom` comes out
/// before the parse and its path is read from the markup instead, as a slide
/// shape's is. A `group_fill` takes the place of an `a:grpFill` (§20.1.8.35).
/// The properties are `None` when the rest does not parse.
fn typed_sp_pr(
    sp_pr: &ooxml_xml::RawXmlElement,
    group_fill: Option<&ooxml_xml::RawXmlElement>,
) -> (Option<CTShapeProperties>, Option<String>) {
    let mut rest = sp_pr.clone();
    let mut custgeom = None;
    for c in &mut rest.children {
        match (c, group_fill) {
            (ooxml_xml::RawXmlNode::Element(e), Some(fill)) if xml_local_name(&e.name) == "grpFill" => *e = fill.clone(),
            _ => {}
        }
    }
    rest.children.retain(|c| match c {
        ooxml_xml::RawXmlNode::Element(e) if xml_local_name(&e.name) == "custGeom" => {
            let mut writer = quick_xml::Writer::new(Vec::new());
            custgeom = e.write_to(&mut writer).ok().and_then(|()| String::from_utf8(writer.into_inner()).ok());
            false
        }
        _ => true,
    });
    (rest.parse_as::<CTShapeProperties>().ok(), custgeom)
}

/// The base colour of a `schemeClr` value (§20.1.2.3.29) through the
/// document's theme and colour mapping ([`ThemeFonts::scheme_color`]), as
/// `#rrggbb`: the scheme callback of the shared shape model. `phClr` has no
/// colour of its own here.
fn scheme_hex(theme: &ThemeFonts, val: &STSchemeColorVal) -> Option<String> {
    theme.scheme_color(&val.to_string()).map(|hex| format!("#{}", hex.trim_start_matches('#')))
}

/// The first child element of `parent` named `name`.
fn child<'a>(parent: &'a ooxml_xml::RawXmlElement, name: &str) -> Option<&'a ooxml_xml::RawXmlElement> {
    parent.children.iter().find_map(|c| match c {
        ooxml_xml::RawXmlNode::Element(e) if xml_local_name(&e.name) == name => Some(e),
        _ => None,
    })
}

/// The style ([`pic_style`]) of the picture a drawing holds (`wp:inline` or
/// `wp:anchor` → `a:graphic` → `a:graphicData` → `pic:pic`, §20.4.2.8,
/// §20.4.2.3), turned by its own `a:xfrm`.
pub(crate) fn picture_style(drawing: &ooxml_wml::types::CTDrawing, theme: &ThemeFonts) -> Option<Box<PictureStyle>> {
    let pic = ["graphic", "graphicData", "pic"].iter().try_fold(holder(drawing)?, |e, name| child(e, name))?;
    pic_style(pic, None, theme)
}

/// The style of a picture (`pic:pic`, §20.2.2.5) that turns by `turn`, or by
/// its own `a:xfrm` alone when `None`: the crop and opacity of its fill
/// (`pic:blipFill`, §20.2.2.1: the `a:alphaModFix` effects of its `a:blip`)
/// and what its shape properties (`pic:spPr`, §20.2.2.6) give it, read by the
/// shared [`crate::engine::shape::picture_style`]. `None` when it sets
/// nothing drawn here.
///
/// Deviations, declared: a picture's style reference (`pic:style`) is not
/// read, so a theme line alone draws no outline. A tiled fill (`a:tile`) is
/// drawn stretched.
fn pic_style(pic: &ooxml_xml::RawXmlElement, turn: Option<Transform>, theme: &ThemeFonts) -> Option<Box<PictureStyle>> {
    let sp_pr = child(pic, "spPr").and_then(|sp_pr| typed_sp_pr(sp_pr, None).0);
    let turn = turn.unwrap_or_else(|| Transform::of_xfrm(sp_pr.as_ref().and_then(|sp| sp.transform.as_deref())));
    let blip_fill = child(pic, "blipFill");
    let crop = blip_fill.map_or_else(ImageCrop::default, blip_crop);
    let alpha_mod_fix = blip_fill.and_then(|f| child(f, "blip")).into_iter().flat_map(|blip| &blip.children).filter_map(|c| match c {
        ooxml_xml::RawXmlNode::Element(e) if xml_local_name(&e.name) == "alphaModFix" => Some(raw_attr(e, "amt")),
        _ => None,
    });
    crate::engine::shape::picture_style(sp_pr.as_ref(), turn, crop, alpha_mod_fix, &|v| scheme_hex(theme, v))
}

/// The crop of a picture's fill (`pic:blipFill`, §20.2.2.1): its `a:srcRect`
/// and its `a:stretch/a:fillRect`, an absent rectangle being zero.
fn blip_crop(blip_fill: &ooxml_xml::RawXmlElement) -> ImageCrop {
    let rect = |e: Option<&ooxml_xml::RawXmlElement>| RelativeRect::from_attrs(|name| e.and_then(|e| raw_attr(e, name)));
    ImageCrop {
        src: rect(child(blip_fill, "srcRect")),
        fill: rect(child(blip_fill, "stretch").and_then(|s| child(s, "fillRect"))),
    }
}

fn find_txbx_content_in(elem: &ooxml_xml::RawXmlElement) -> Option<CTTxbxContent> {
    let ln = xml_local_name(&elem.name);
    if ln == "txbxContent" {
        return elem.parse_as::<CTTxbxContent>().ok();
    }
    for child in &elem.children {
        let ooxml_xml::RawXmlNode::Element(ref e) = child else { continue };
        if let Some(content) = find_txbx_content_in(e) {
            return Some(content);
        }
    }
    None
}

pub(crate) fn extract_pict_text_box(pict: &ooxml_wml::types::CTPicture) -> Option<ExtractedTextBox> {
    for child in &pict.extra_children {
        let ooxml_xml::RawXmlNode::Element(ref elem) = child.node else { continue };
        let ln = xml_local_name(&elem.name);
        if !matches!(ln, "shape" | "rect" | "roundrect" | "oval") { continue; }
        if let Some(content) = find_txbx_content_in(elem) {
            let off = |name: &str| elem.attributes.iter().any(|(a, v)| xml_local_name(a) == name && (v == "f" || v == "false"));
            let fill = raw_attr(elem, "fillcolor").map(vml_color_to_css).filter(|_| !off("filled"));
            let stroke = raw_attr(elem, "strokecolor").map_or_else(|| "#000000".to_string(), vml_color_to_css);
            let textbox = vml_find_descendant(elem, "textbox");
            return Some(ExtractedTextBox {
                content: Some(BoxContent::Story(content)),
                is_anchored: false,
                size: extract_vml_dimensions(pict).unwrap_or((200.0, 100.0)),
                frame: TextBoxFrame {
                    // A rectangle, filled and outlined in the shape's colours.
                    // Declared: the stroke's weight and dash are not read;
                    // the outline is a solid 1 px line.
                    paint: ShapePaint {
                        fill: fill.map(ShapeFill::Solid),
                        outline: (!off("stroked")).then(|| ShapeOutline { color: stroke, width_px: 1.0, ..Default::default() }),
                        ..ShapePaint::default()
                    },
                    insets: textbox.and_then(|t| raw_attr(t, "inset")).map_or_else(Insets::default_px, vml_insets),
                    anchor: match vml_style_value(elem, "v-text-anchor") {
                        Some(v) if v.starts_with("middle") => TextBoxAnchor::Center,
                        Some(v) if v.starts_with("bottom") => TextBoxAnchor::Bottom,
                        _ => TextBoxAnchor::Top,
                    },
                    text_color: None,
                    // Deviation, declared: the `rotation` and `flip` of the
                    // shape's CSS `style` (Part 4 §19.1.2) are not read; the
                    // box draws upright. Neither is a legacy shape's shadow,
                    // VML's own `v:shadow` (Part 4 §19.1.2.18).
                    transform: Transform::default(),
                    text_transform: Transform::default(),
                },
            });
        }
    }
    None
}

/// `v:textbox@inset` (Part 4 §19.1.2.22): left, top, right, bottom, separated
/// by commas or spaces; a missing value takes its default.
fn vml_insets(raw: &str) -> Insets {
    let d = Insets::default_px();
    // Commas, when present, delimit (an empty slot keeps its default);
    // otherwise whitespace does.
    let parts: Vec<&str> = if raw.contains(',') {
        raw.split(',').map(str::trim).collect()
    } else {
        raw.split_whitespace().collect()
    };
    let mut parts = parts.into_iter();
    let mut next = |default: f64| match parts.next() {
        Some(v) if !v.is_empty() => css_length_to_px(v),
        _ => default,
    };
    Insets { left: next(d.left), top: next(d.top), right: next(d.right), bottom: next(d.bottom) }
}

/// One property of a VML element's `style` attribute.
fn vml_style_value<'a>(elem: &'a ooxml_xml::RawXmlElement, key: &str) -> Option<&'a str> {
    raw_attr(elem, "style")?.split(';').find_map(|part| {
        let (k, v) = part.split_once(':')?;
        (k.trim() == key).then(|| v.trim())
    })
}

/// Extract width/height from VML shape's CSS style attribute.
fn extract_vml_dimensions(pict: &ooxml_wml::types::CTPicture) -> Option<(f64, f64)> {
    for child in &pict.extra_children {
        let ooxml_xml::RawXmlNode::Element(ref elem) = child.node else { continue };
        let ln = xml_local_name(&elem.name);
        if !matches!(ln, "shape" | "rect" | "roundrect" | "oval") { continue; }
        let style_str = raw_attr(elem, "style").unwrap_or("");
        let mut w = None;
        let mut h = None;
        for part in style_str.split(';') {
            let part = part.trim();
            if let Some((k, v)) = part.split_once(':') {
                match k.trim() {
                    "width" => w = Some(css_length_to_px(v.trim())),
                    "height" => h = Some(css_length_to_px(v.trim())),
                    _ => {}
                }
            }
        }
        if let (Some(ww), Some(hh)) = (w, h) {
            return Some((ww, hh));
        }
    }
    None
}

#[cfg(test)]
mod dist_tests {
    use super::*;
    use ooxml_xml::{PositionedNode, RawXmlElement, RawXmlNode};

    /// Build a `CTDrawing` whose first `extra_child` is `<wp:NAME ...attrs/>`.
    fn drawing_with(name: &str, attrs: &[(&str, &str)]) -> ooxml_wml::types::CTDrawing {
        let elem = RawXmlElement {
            name: name.to_string(),
            attributes: attrs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            children: Vec::new(),
            self_closing: true,
        };
        let mut d = ooxml_wml::types::CTDrawing::default();
        d.extra_children
            .push(PositionedNode::new(0, RawXmlNode::Element(elem)));
        d
    }

    /// The left, top, right and bottom room of `d`, which does not turn.
    fn upright_room(d: &ooxml_wml::types::CTDrawing) -> [f64; 4] {
        let Room { left, top, right, bottom } = Room::of(d, (100.0, 100.0), Transform::default());
        [left, top, right, bottom]
    }

    /// §20.4.2.3: an anchor's distances apply to each side its wrap element
    /// does not set; a side the wrap element sets keeps its own.
    #[test]
    fn a_bare_wrap_element_takes_the_anchors_distances() {
        let mut d = drawing_with("wp:anchor", &[("distL", "114300"), ("distR", "114300"), ("distT", "0"), ("distB", "0")]);
        let ooxml_xml::RawXmlNode::Element(ref mut anchor) = d.extra_children[0].node else { unreachable!() };
        anchor.self_closing = false;
        anchor.children.push(RawXmlNode::Element(RawXmlElement {
            name: "wp:wrapSquare".into(),
            attributes: vec![("wrapText".into(), "bothSides".into()), ("distR".into(), "228600".into())],
            children: Vec::new(),
            self_closing: true,
        }));
        let wrap = parse_anchor(&d, (100.0, 100.0), Transform::default()).wrap;
        assert_eq!((wrap.dist_l, wrap.dist_r), (12.0, 24.0), "left from the anchor, right from the wrap element");
    }

    #[test]
    fn reads_all_four_dist_attrs_from_inline_in_emu_to_px() {
        // 457200 EMU = 0.5" = 48px (9525 EMU/px); 228600 = 0.25" = 24px.
        let d = drawing_with(
            "wp:inline",
            &[
                ("distL", "457200"),
                ("distT", "228600"),
                ("distR", "457200"),
                ("distB", "228600"),
            ],
        );
        assert_eq!(upright_room(&d), [48.0, 24.0, 48.0, 24.0]);
    }

    #[test]
    fn missing_dist_attrs_default_to_zero() {
        // §20.4.2.8 / ST_WrapDistance §20.4.3.6 default is 0.
        let d = drawing_with("wp:inline", &[("distL", "95250")]);
        assert_eq!(upright_room(&d), [10.0, 0.0, 0.0, 0.0]);
    }

    /// §20.4.2.3: an anchor's distances are its wrapping's, not its room's.
    #[test]
    fn an_anchors_dist_attrs_are_no_part_of_its_room() {
        let d = drawing_with("wp:anchor", &[("distT", "95250"), ("distB", "190500")]);
        assert_eq!(upright_room(&d), [0.0; 4]);
    }

    #[test]
    fn no_inline_or_anchor_yields_all_zero() {
        let d = ooxml_wml::types::CTDrawing::default();
        assert_eq!(upright_room(&d), [0.0; 4]);
    }
}

#[cfg(test)]
mod text_box_frame_tests {
    use super::*;

    /// Parse one element (and its subtree) from markup.
    fn raw(xml: &str) -> ooxml_xml::RawXmlElement {
        let mut reader = quick_xml::Reader::from_str(xml);
        loop {
            match reader.read_event().expect("xml") {
                quick_xml::events::Event::Start(e) => {
                    return ooxml_xml::RawXmlElement::from_reader(&mut reader, &e).expect("element");
                }
                quick_xml::events::Event::Eof => panic!("no element"),
                _ => {}
            }
        }
    }

    fn theme() -> ThemeFonts {
        ThemeFonts::with_colors(&[("dk1", "000000"), ("lt1", "FFFFFF"), ("accent1", "4472C4")])
    }

    /// The frame of a 100 by 50 px shape holding `inner`.
    fn wsp(inner: &str) -> TextBoxFrame {
        wsp_frame(&raw(&format!("<wps:wsp>{inner}</wps:wsp>")), &theme(), None, None, (100.0, 50.0))
    }

    fn fill(f: &TextBoxFrame) -> Option<&str> {
        f.paint.solid_fill_hex()
    }

    fn line(f: &TextBoxFrame) -> Option<(&str, f64)> {
        f.paint.outline.as_ref().map(|o| (o.color.as_str(), o.width_px))
    }

    #[test]
    fn no_body_properties_means_the_spec_defaults() {
        let f = wsp("<wps:spPr/>");
        assert_eq!(f.insets, Insets::default_px());
        assert_eq!(f.anchor, TextBoxAnchor::Top);
        assert!((f.insets.left - 9.6).abs() < 1e-9 && (f.insets.top - 4.8).abs() < 1e-9, "0.1 and 0.05 inch");
    }

    #[test]
    fn body_properties_set_margins_and_vertical_position() {
        let f = wsp(r#"<wps:bodyPr lIns="0" tIns="91440" rIns="182880" anchor="ctr"/>"#);
        assert_eq!(f.insets.left, 0.0);
        assert!((f.insets.top - 9.6).abs() < 1e-9);
        assert!((f.insets.right - 19.2).abs() < 1e-9);
        assert!((f.insets.bottom - 4.8).abs() < 1e-9, "an omitted margin keeps its default");
        assert_eq!(f.anchor, TextBoxAnchor::Center);
        assert_eq!(wsp(r#"<wps:bodyPr anchor="b"/>"#).anchor, TextBoxAnchor::Bottom);
    }

    #[test]
    fn word_text_box_colours_come_from_the_theme() {
        // Word's Insert > Text Box: a white (lt1) fill and a 0.5 pt black outline.
        let f = wsp(r#"<wps:spPr><a:prstGeom prst="rect"/><a:solidFill><a:schemeClr val="lt1"/></a:solidFill><a:ln w="6350"><a:solidFill><a:prstClr val="black"/></a:solidFill></a:ln></wps:spPr>"#);
        assert_eq!(fill(&f), Some("#FFFFFF"));
        assert_eq!(line(&f), Some(("#000000", emu_to_px(6350))));
        // tx1 maps to dk1; lumMod/lumOff and alpha apply.
        let tinted = wsp(r#"<wps:spPr><a:solidFill><a:schemeClr val="accent1"><a:lumMod val="20000"/><a:lumOff val="80000"/></a:schemeClr></a:solidFill></wps:spPr>"#);
        assert_ne!(fill(&tinted), Some("#4472C4"), "modifiers apply");
        let clear = wsp(r#"<wps:spPr><a:solidFill><a:srgbClr val="FF0000"><a:alpha val="50000"/></a:srgbClr></a:solidFill></wps:spPr>"#);
        assert_eq!(fill(&clear), Some("rgba(255,0,0,0.500)"));
    }

    /// Every colour model and transform reaches a text-box frame through the
    /// shared resolver (§20.1.2.3).
    #[test]
    fn frame_colours_use_every_colour_model() {
        let fill = |clr: &str| wsp(&format!("<wps:spPr><a:solidFill>{clr}</a:solidFill></wps:spPr>")).paint.solid_fill_hex().map(str::to_string);
        // scRGB is linear light: 50 % is BC, not 80.
        assert_eq!(fill(r#"<a:scrgbClr r="50%" g="50%" b="50%"/>"#).as_deref(), Some("#BCBCBC"));
        assert_eq!(fill(r#"<a:hslClr hue="14400000" sat="100%" lum="50%"/>"#).as_deref(), Some("#0000FF"));
        assert_eq!(fill(r#"<a:prstClr val="cornflowerBlue"/>"#).as_deref(), Some("#6495ED"));
        assert_eq!(fill(r#"<a:sysClr val="btnFace"/>"#).as_deref(), Some("#F0F0F0"));
        assert_eq!(fill(r#"<a:srgbClr val="00FF00"><a:tint val="50000"/></a:srgbClr>"#).as_deref(), Some("#BCFFBC"));
        assert_eq!(fill(r#"<a:srgbClr val="FF0000"><a:comp/></a:srgbClr>"#).as_deref(), Some("#00FFFF"));
    }

    /// Word's Shape Effects > Shadow > Offset Diagonal Bottom Right: a 10 pt
    /// shadow at 45° (9.428 px right and down), blurred by 4 pt,
    /// in black at 40 %. Word writes `rotWithShape="0"`, so the shadow holds
    /// its page direction while the box turns; without the attribute it turns
    /// with the box, as §A.4.1's default says.
    #[test]
    fn a_text_box_reads_its_outer_shadow() {
        let shdw = r#"<a:effectLst><a:outerShdw blurRad="50800" dist="127000" dir="2700000" rotWithShape="0"><a:srgbClr val="000000"><a:alpha val="40000"/></a:srgbClr></a:outerShdw></a:effectLst>"#;
        let box_with = |extra: &str, xfrm: &str| {
            wsp(&format!(r#"<wps:spPr><a:xfrm {xfrm}><a:off x="0" y="0"/><a:ext cx="100" cy="100"/></a:xfrm><a:prstGeom prst="rect"/><a:solidFill><a:srgbClr val="EEEEEE"/></a:solidFill>{extra}</wps:spPr>"#)).paint.shadow
        };
        let diagonal = emu_to_px(127_000) * std::f64::consts::FRAC_1_SQRT_2;
        let shadow = box_with(shdw, "").expect("the shadow is read");
        assert_eq!(shadow.color, "rgba(0,0,0,0.400)");
        assert!((shadow.dx - diagonal).abs() < 1e-9 && (shadow.dy - diagonal).abs() < 1e-9, "{shadow:?}");
        assert!((shadow.blur - crate::engine::effect::blur_px(50_800)).abs() < 1e-9, "{shadow:?}");
        // A quarter-turned box: held still by `rotWithShape="0"`, turned with
        // the box without it (the schema default).
        let still = box_with(shdw, r#"rot="5400000""#).expect("the shadow is read");
        assert!((still.dx - diagonal).abs() < 1e-9, "held still: {still:?}");
        let turned = box_with(&shdw.replace(r#" rotWithShape="0""#, ""), r#"rot="5400000""#).expect("the shadow is read");
        assert!((turned.dx + diagonal).abs() < 1e-9 && (turned.dy - diagonal).abs() < 1e-9, "turned a quarter: {turned:?}");
        // No effect list, and an empty one.
        assert_eq!(box_with("", ""), None, "no effect list");
        assert_eq!(box_with("<a:effectLst/>", ""), None, "an empty effect list");
        // A box in another preset casts it too, now that its silhouette draws.
        let oval = wsp(&format!(r#"<wps:spPr><a:prstGeom prst="ellipse"/><a:solidFill><a:srgbClr val="EEEEEE"/></a:solidFill>{shdw}</wps:spPr>"#));
        assert_eq!(oval.paint.shadow, Some(shadow), "the oval's fill casts it");
    }

    #[test]
    fn a_shape_without_its_own_fill_or_line_uses_its_style() {
        // Word's Insert > Shapes rectangle: accent1 fill, accent1-shaded line.
        let f = wsp(r#"<wps:spPr><a:prstGeom prst="rect"/></wps:spPr><wps:style><a:lnRef idx="2"><a:schemeClr val="accent1"><a:shade val="50000"/></a:schemeClr></a:lnRef><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"/><a:fontRef idx="minor"/></wps:style>"#);
        assert_eq!(fill(&f), Some("#4472C4"));
        let (_, width) = line(&f).expect("the style's line");
        assert!((width - emu_to_px(12_700)).abs() < 1e-9, "lnRef 2 is 1 pt in a theme with no format scheme");
        let none = wsp(r#"<wps:spPr><a:noFill/><a:ln><a:noFill/></a:ln></wps:spPr><wps:style><a:lnRef idx="2"><a:schemeClr val="accent1"/></a:lnRef><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"/><a:fontRef idx="minor"/></wps:style>"#);
        assert_eq!((fill(&none), line(&none)), (None, None), "the shape's own noFill wins");
    }

    /// A box in a preset that is not a rectangle fills and outlines that
    /// preset's silhouette (§20.1.9.18); its margins still place its text.
    #[test]
    fn a_text_box_in_an_ellipse_fills_and_outlines_the_ellipse() {
        let f = wsp(r#"<wps:spPr><a:prstGeom prst="ellipse"/><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill><a:ln><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln></wps:spPr><wps:bodyPr lIns="0"/>"#);
        assert_eq!(f.paint.geometry, crate::engine::geom::preset_path("ellipse", 100.0, 50.0, &[]), "the ellipse, at the frame's size");
        assert_eq!(fill(&f).map(str::to_ascii_lowercase).as_deref(), Some("#ff0000"));
        assert_eq!(line(&f).map(|(c, _)| c.to_ascii_lowercase()).as_deref(), Some("#000000"));
        assert_eq!(f.insets.left, 0.0, "margins still apply to the text");
    }

    #[test]
    fn a_rounded_text_box_draws_rounded_corners() {
        use crate::engine::geom::PathCmd;
        let f = wsp(r#"<wps:spPr><a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 25000"/></a:avLst></a:prstGeom><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln></wps:spPr>"#);
        let path = f.paint.geometry.expect("a rounded rectangle");
        let arcs = path.iter().filter(|c| matches!(c, PathCmd::Arc { .. })).count();
        assert_eq!(arcs, 4, "four rounded corners: {path:?}");
        assert!(path.iter().any(|c| matches!(c, PathCmd::Arc { rx, .. } if (rx - 12.5).abs() < 1e-9)), "the radius is a quarter of the short side: {path:?}");
    }

    #[test]
    fn a_gradient_text_box_keeps_every_stop_and_its_angle() {
        let f = wsp(r#"<wps:spPr><a:gradFill><a:gsLst><a:gs pos="100000"><a:schemeClr val="accent1"/></a:gs><a:gs pos="0"><a:srgbClr val="FFFFFF"/></a:gs><a:gs pos="50000"><a:srgbClr val="FF0000"/></a:gs></a:gsLst><a:lin ang="2700000" scaled="1"/></a:gradFill></wps:spPr>"#);
        let Some(ShapeFill::Gradient { stops, angle_deg }) = &f.paint.fill else { panic!("a gradient: {:?}", f.paint.fill) };
        let stops: Vec<(f64, String)> = stops.iter().map(|(p, c)| (*p, c.to_ascii_lowercase())).collect();
        assert_eq!(stops, [(0.0, "#ffffff".to_string()), (0.5, "#ff0000".to_string()), (1.0, "#4472c4".to_string())], "sorted by position");
        assert_eq!(*angle_deg, 45.0);
        assert_eq!(f.backdrop().map(str::to_ascii_lowercase).as_deref(), Some("#ffffff"), "automatic text reads its first stop");
    }

    #[test]
    fn a_dashed_outline_keeps_its_dash() {
        let f = wsp(r#"<wps:spPr><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill><a:prstDash val="sysDot"/></a:ln></wps:spPr>"#);
        assert_eq!(f.paint.outline.and_then(|o| o.dash), Some(vec![1.0, 1.0]), "1 on, 1 off, in line widths");
    }

    /// The typed parser rejects a freeform's path points, so the `custGeom`
    /// is read from its markup while the rest of the properties parse typed.
    #[test]
    fn a_custom_geometry_text_box_reads_its_path_although_the_typed_parse_cannot() {
        use crate::engine::geom::PathCmd;
        let cust = r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="100"/></a:moveTo><a:lnTo><a:pt x="50" y="0"/></a:lnTo><a:lnTo><a:pt x="100" y="100"/></a:lnTo><a:close/></a:path></a:pathLst></a:custGeom>"#;
        let sp_pr = format!(r#"<wps:spPr>{cust}<a:solidFill><a:srgbClr val="00B050"/></a:solidFill></wps:spPr>"#);
        assert!(raw(&sp_pr).parse_as::<CTShapeProperties>().is_err(), "the typed parse alone fails on the custGeom");
        let f = wsp(&sp_pr);
        let path = f.paint.geometry.as_deref().expect("the freeform path");
        assert_eq!(path[..3], [PathCmd::MoveTo { x: 0.0, y: 50.0 }, PathCmd::LineTo { x: 50.0, y: 0.0 }, PathCmd::LineTo { x: 100.0, y: 50.0 }], "scaled to 100 by 50 px");
        assert_eq!(fill(&f).map(str::to_ascii_lowercase).as_deref(), Some("#00b050"), "the rest parsed");
    }

    #[test]
    fn unparseable_shape_properties_draw_no_frame() {
        let f = wsp(r#"<wps:spPr><a:prstGeom prst="rect"/><a:solidFill><a:srgbClr/></a:solidFill><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln></wps:spPr><wps:bodyPr lIns="0"/>"#);
        assert_eq!(f.paint, ShapePaint::default(), "no silhouette, fill, outline or shadow");
        assert_eq!(f.insets.left, 0.0, "the text is still placed");
    }

    #[test]
    fn vml_insets_keep_defaults_for_missing_values() {
        let d = Insets::default_px();
        assert_eq!(vml_insets("0,0,0,0"), Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 });
        let partial = vml_insets("32pt,35pt,,");
        assert!((partial.left - 32.0 * 4.0 / 3.0).abs() < 1e-9 && (partial.top - 35.0 * 4.0 / 3.0).abs() < 1e-9);
        assert_eq!((partial.right, partial.bottom), (d.right, d.bottom));
        let comma_space = vml_insets("20pt, 30pt");
        assert!((comma_space.top - 40.0).abs() < 1e-9, "a space after a comma is not a separator");
        let spaced = vml_insets("1mm 2mm 3mm 4mm");
        assert!((spaced.bottom - 4.0 * 96.0 / 25.4).abs() < 1e-9);
    }
}
