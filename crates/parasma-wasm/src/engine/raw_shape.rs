//! The drawing markup that Word's groups, a sheet's drawings and slides share, read from
//! elements the parser keeps raw: where an object lies and how it turns, whether
//! it is hidden, its shape properties and the style of a picture. They spell
//! their elements with prefixes of their own (`wps:`, `pic:`, `xdr:`, `p:`) and mean the
//! same DrawingML types by them (§20.1), so names are compared without prefix.

use std::rc::Rc;

use ooxml_dml::types::{EGFillProperties, STSchemeColorVal};
use ooxml_xml::{RawXmlElement, RawXmlNode};

use crate::engine::fonts::ThemeFonts;
use crate::engine::images::{ImageCrop, PictureStyle, RelativeRect};
use crate::engine::raw_xml::{child, elements, raw_attr, xml_local_name};
use crate::engine::shape::{BlipLook, GroupFill, ShapeProps};
use crate::engine::transform::{EmuBox, Transform};
use crate::engine::typed_xml::parse_as;

/// The non-visual properties of an object (`cNvPr`, §20.1.2.2.8). Word's shapes
/// have them as a child, its pictures and all the objects of a sheet in a holder
/// (`pic:nvPicPr`, `xdr:nvSpPr`).
fn own_props(member: &RawXmlElement) -> Option<&RawXmlElement> {
    let held = || elements(member).filter(|e| xml_local_name(&e.name).starts_with("nv")).find_map(|holder| child(holder, "cNvPr"));
    child(member, "cNvPr").or_else(held)
}

/// Whether an object is hidden: its own non-visual properties say so (`@hidden`).
/// Declared: in a Word group as for a whole drawing (`wp:docPr@hidden`), and not
/// measured.
pub(crate) fn member_is_hidden(member: &RawXmlElement) -> bool {
    own_props(member).and_then(|p| raw_attr(p, "hidden")).is_some_and(crate::on_off)
}

/// What a click on an object does (`a:hlinkClick`, §21.1.2.3.5).
pub(crate) fn member_click(member: &RawXmlElement) -> Option<&RawXmlElement> {
    child(own_props(member)?, "hlinkClick")
}

/// The box and the turn of the `xfrm` in `props`: the `a:xfrm` of shape or
/// group properties (§20.1.7.6, §20.1.7.5), or the `wpg:xfrm` or `xdr:xfrm` of
/// a graphic frame. `None` without an `a:off` and an `a:ext`.
pub(crate) fn xfrm_of(props: &RawXmlElement) -> Option<(EmuBox, Transform)> {
    box_and_turn(child(props, "xfrm")?)
}

/// The same of an element that is one itself, whatever its name is.
pub(crate) fn box_and_turn(xfrm: &RawXmlElement) -> Option<(EmuBox, Transform)> {
    let ((off_x, off_y), (ext_cx, ext_cy)) = (emu_pair(child(xfrm, "off")?, "x", "y"), emu_pair(child(xfrm, "ext")?, "cx", "cy"));
    Some((EmuBox { off_x, off_y, ext_cx, ext_cy }, Transform::from_attrs(|name| raw_attr(xfrm, name))))
}

/// Two EMU attributes of `e`, an absent or unreadable one 0.
pub(crate) fn emu_pair(e: &RawXmlElement, a: &str, b: &str) -> (i64, i64) {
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
/// to leave them out places its members; the second is for [`space_in`]. Not measured.
pub(crate) fn child_space(props: Option<&RawXmlElement>, frame: EmuBox) -> EmuBox {
    let xfrm = props.and_then(|p| child(p, "xfrm"));
    let pair = |name, a, b| xfrm.and_then(|x| child(x, name)).map_or((0, 0), |e| emu_pair(e, a, b));
    let ((off_x, off_y), (cx, cy)) = (pair("chOff", "x", "y"), pair("chExt", "cx", "cy"));
    space_in(EmuBox { off_x, off_y, ext_cx: cx, ext_cy: cy }, frame)
}

/// The space `space` for what is laid onto `frame`: on an axis on which it is empty it has
/// the size of the frame, so that nothing scales there.
pub(crate) fn space_in(space: EmuBox, frame: EmuBox) -> EmuBox {
    let size = |space: i64, own: i64| if space > 0 { space } else { own.max(1) };
    EmuBox { ext_cx: size(space.ext_cx, frame.ext_cx), ext_cy: size(space.ext_cy, frame.ext_cy), ..space }
}

/// The fill element among the properties `props` of a shape, a group or a background
/// (`EG_FillProperties`, §20.1.8).
pub(crate) fn fill_of(props: &RawXmlElement) -> Option<&RawXmlElement> {
    let fills = ["noFill", "solidFill", "gradFill", "blipFill", "pattFill", "grpFill"];
    elements(props).find(|e| fills.contains(&xml_local_name(&e.name)))
}

/// The fill that a group with the properties `props` gives its members (§20.1.8): its own,
/// or that of the group around it, `outer`, if it takes that itself.
pub(crate) fn group_fill(
    props: Option<&RawXmlElement>,
    outer: Option<&Rc<GroupFill>>,
    key: &mut dyn FnMut(&str) -> Option<String>,
) -> Option<Rc<GroupFill>> {
    let own = fill_of(props?)?;
    if xml_local_name(&own.name) == "grpFill" {
        return outer.cloned();
    }
    let mut fill = parse_as(own)?;
    key_picture(Some(&mut fill), key);
    Some(GroupFill::new(fill))
}

/// Puts the key of the picture of `fill` (`a:blip@r:embed`, §20.1.8.13) in the place of the id
/// of its relationship, which means nothing without the part that it is in. A picture for
/// which `key` has none is not drawn.
pub(crate) fn key_picture(fill: Option<&mut EGFillProperties>, key: &mut dyn FnMut(&str) -> Option<String>) {
    if let Some(EGFillProperties::BlipFill(fill)) = fill {
        if let Some(blip) = &mut fill.blip {
            blip.embed = blip.embed.as_deref().and_then(key);
        }
    }
}

/// A shape's or picture's shape properties (`wps:spPr`, `pic:spPr`, `xdr:spPr`, `p:spPr`:
/// `a:CT_ShapeProperties`, §20.1.2.2.35) as the shared
/// shape model reads them. The generated types cannot hold a `custGeom`'s path points,
/// so the `custGeom` comes out before the parse and its path is read from the markup
/// instead. `None` when the rest does not parse.
pub(crate) fn shape_props(sp_pr: &RawXmlElement, group_fill: Option<&Rc<GroupFill>>) -> Option<ShapeProps> {
    let mut rest = sp_pr.clone();
    let mut custgeom = None;
    rest.children.retain(|c| match c {
        RawXmlNode::Element(e) if xml_local_name(&e.name) == "custGeom" => {
            let mut writer = quick_xml::Writer::new(Vec::new());
            custgeom = e.write_to(&mut writer).ok().and_then(|()| String::from_utf8(writer.into_inner()).ok());
            false
        }
        _ => true,
    });
    Some(ShapeProps { typed: parse_as(&rest)?, custgeom, group_fill: group_fill.cloned() })
}

/// The base colour of a `schemeClr` value (§20.1.2.3.29) through the
/// document's theme and colour mapping ([`ThemeFonts::scheme_color`]), as
/// `#rrggbb`: the scheme callback of the shared shape model. `phClr` has no
/// colour of its own here.
pub(crate) fn scheme_hex(theme: &ThemeFonts, val: &STSchemeColorVal) -> Option<String> {
    theme.scheme_color(&val.to_string()).map(|hex| format!("#{}", hex.trim_start_matches('#')))
}

/// The style of a picture (`pic:pic`, §20.2.2.5, `xdr:pic`, §20.5.2.25) that
/// turns by `turn`, or by its own `a:xfrm` alone when `None`: the crop of
/// its fill (`blipFill`, §20.2.2.1, §20.5.2.2), what the effects of its `a:blip` make of the
/// picture ([`BlipLook`]) and what its shape properties (`spPr`) give it, read by the
/// shared [`crate::engine::shape::picture_style`]. `None` when it sets
/// nothing drawn here.
///
/// Deviations, declared: a picture's style reference (`style`) is not read, so
/// a theme line or a theme effect alone draws nothing. A hand-drawn silhouette
/// (`a:custGeom`) draws as the whole rectangle. A tiled fill (`a:tile`) is
/// drawn stretched.
pub(crate) fn pic_style(pic: &RawXmlElement, turn: Option<Transform>, theme: &ThemeFonts) -> Option<Box<PictureStyle>> {
    let sp_pr = child(pic, "spPr").and_then(|sp_pr| shape_props(sp_pr, None)).map(|props| props.typed);
    let turn = turn.unwrap_or_else(|| Transform::of_xfrm(sp_pr.as_ref().and_then(|sp| sp.transform.as_deref())));
    let blip_fill = child(pic, "blipFill");
    let crop = blip_fill.map_or_else(ImageCrop::default, blip_crop);
    let scheme = |v: &_| scheme_hex(theme, v);
    let blip = blip_fill.and_then(|f| child(f, "blip")).filter(|blip| elements(blip).any(|e| xml_local_name(&e.name) != "extLst"));
    let look = BlipLook::of(blip.and_then(parse_as).as_ref(), &scheme);
    crate::engine::shape::picture_style(sp_pr.as_ref(), turn, crop, look, &scheme)
}

/// The crop of a picture's fill (`blipFill`): its `a:srcRect` and its
/// `a:stretch/a:fillRect`, an absent rectangle being zero.
fn blip_crop(blip_fill: &RawXmlElement) -> ImageCrop {
    let rect = |e: Option<&RawXmlElement>| RelativeRect::from_attrs(|name| e.and_then(|e| raw_attr(e, name)));
    ImageCrop {
        src: rect(child(blip_fill, "srcRect")),
        fill: rect(child(blip_fill, "stretch").and_then(|s| child(s, "fillRect"))),
    }
}
