//! The VML reader (ECMA-376 Part 4 §19.1, the drawing markup of Word's
//! legacy shapes, pictures and watermarks and of Excel's comment boxes).
//! [`VmlShape::read`] reads one shape element once, with the shapetype it
//! names behind it (§19.1.2.20): what it holds ([`VmlKind`]), its `style`
//! (§19.1.2.19), its fill (§19.1.2.5) and its stroke (§19.1.2.21), and
//! [`VmlShape::paint`] gives the paint they make in the shared shape model.
//! It names no format's types: a format reads what the shape holds (a text
//! box's story, a picture's relationship) and places it.
//!
//! Numbers are as Part 4 writes them: a length is CSS's; a fraction may be
//! 16.16 fixed point, `Nf` being N / 65,536 (§19.1.2.5 `opacity`); an angle
//! written `Nfd` is in §19.1.2.4's `fd` units, N / 65,536 of a degree.

use std::collections::HashMap;

use ooxml_xml::{RawXmlElement, RawXmlNode};

use super::color::{css_color, preset_color, system_color};
use super::images::{ImageCrop, PictureStyle, RelativeRect};
use super::raw_xml::{decode_xml_entities, raw_attr, xml_local_name};
use super::shape::{ShapeFill, ShapeOutline, ShapePaint, DEFAULT_OUTLINE_PX};
use super::transform::Transform;
use super::units::{emu_to_px, pt_to_px, EMU_PER_PX};

/// The shapetypes a shape may name by its `type` (Part 4 §19.1.2.20): the
/// ones it is given, by id, then Word's standard one for a `#_x0000_tN`
/// they do not hold.
pub(crate) struct VmlShapeTypes<'a> {
    by_id: HashMap<&'a str, &'a RawXmlElement>,
}

impl<'a> VmlShapeTypes<'a> {
    /// The `v:shapetype` elements among `elems`.
    pub(crate) fn new(elems: impl IntoIterator<Item = &'a RawXmlElement>) -> Self {
        let by_id = elems
            .into_iter()
            .filter(|e| xml_local_name(&e.name) == "shapetype")
            .filter_map(|e| Some((raw_attr(e, "id")?, e)))
            .collect();
        VmlShapeTypes { by_id }
    }

    /// The shapetype a shape's `type`, `#id`, names.
    fn get(&self, reference: &str) -> Option<Source<'a>> {
        let id = reference.trim().trim_start_matches('#');
        match self.by_id.get(id) {
            Some(shapetype) => Some(Source::Element(shapetype)),
            None => standard_type(id).map(Source::Standard),
        }
    }
}

/// What Word's standard shapetypes set of the keys read here, for the one a
/// `#_x0000_tN` names, N being its shape type: an arc (19), a straight (32)
/// or bent (34) connector and a picture frame (75) are not filled, and a
/// picture frame is not stroked.
///
/// Declared: Part 4 defines no shapetype. These are Word's, as the documents
/// that define them write them; its others, the text box (202) and WordArt
/// (136) among them, set none of these keys.
const STANDARD_TYPES: [(u32, &[(&str, &str)]); 4] = [
    (19, &[("filled", "f")]),
    (32, &[("filled", "f")]),
    (34, &[("filled", "f")]),
    (75, &[("filled", "f"), ("stroked", "f")]),
];

fn standard_type(id: &str) -> Option<&'static [(&'static str, &'static str)]> {
    let spt = standard_type_number(id)?;
    STANDARD_TYPES
        .iter()
        .find(|(n, _)| *n == spt)
        .map(|(_, keys)| *keys)
}

/// Word's shape type for plain-text WordArt, a line of text stretched
/// across its shape (MS-ODRAW `msosptTextPlainText`).
const PLAIN_TEXT: u32 = 136;

/// The shape type N a shapetype id `_x0000_tN` names, as Word names its own.
fn standard_type_number(id: &str) -> Option<u32> {
    id.strip_prefix("_x0000_t")?.parse().ok()
}

/// A shape element, or the shapetype behind it.
#[derive(Clone, Copy)]
enum Source<'a> {
    Element(&'a RawXmlElement),
    Standard(&'static [(&'static str, &'static str)]),
}

impl<'a> Source<'a> {
    fn attr(self, name: &str) -> Option<&'a str> {
        match self {
            Source::Element(e) => raw_attr(e, name),
            Source::Standard(keys) => keys.iter().find(|(k, _)| *k == name).map(|(_, v)| *v),
        }
    }

    fn child(self, local: &str) -> Option<&'a RawXmlElement> {
        let Source::Element(e) = self else {
            return None;
        };
        e.children.iter().find_map(|c| match c {
            RawXmlNode::Element(c) if xml_local_name(&c.name) == local => Some(c),
            _ => None,
        })
    }

    /// Its `style` declarations in order. Entities are decoded before the
    /// split: Word writes `font-family:&quot;Calibri&quot;`, whose `;` ends
    /// no declaration.
    fn style(self) -> Vec<(String, String)> {
        let Source::Element(e) = self else {
            return Vec::new();
        };
        decode_xml_entities(raw_attr(e, "style").unwrap_or(""))
            .split(';')
            .filter_map(|d| d.split_once(':'))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect()
    }
}

/// A shape and the shapetype it names: a key the shape does not set, its
/// shapetype's says (Part 4 §19.1.2.20).
struct Merged<'a> {
    shape: Source<'a>,
    shapetype: Option<Source<'a>>,
}

impl<'a> Merged<'a> {
    fn each(&self) -> impl Iterator<Item = Source<'a>> {
        std::iter::once(self.shape).chain(self.shapetype)
    }

    fn child(&self, local: &str) -> Option<&'a RawXmlElement> {
        self.each().find_map(|s| s.child(local))
    }

    /// The shape's type, as Word numbers its shapes: its own `o:spt`, else
    /// its shapetype's, else the N of a `type` naming Word's `#_x0000_tN`.
    fn shape_type(&self) -> Option<u32> {
        self.each()
            .find_map(|s| s.attr("spt"))
            .and_then(|n| n.trim().parse().ok())
            .or_else(|| standard_type_number(self.shape.attr("type")?.trim().trim_start_matches('#')))
    }

    /// A setting kept on the element `sub` as `key` and on the shape as
    /// `attr` (`v:fill@color` and `fillcolor`): the element's wins over the
    /// shape's (§19.1.2.5, §19.1.2.21), and both of the shape over its
    /// shapetype's.
    fn setting(&self, sub: &str, key: &str, attr: Option<&str>) -> Option<&'a str> {
        self.each().find_map(|s| {
            s.child(sub)
                .and_then(|e| raw_attr(e, key))
                .or_else(|| attr.and_then(|a| s.attr(a)))
        })
    }
}

/// One VML shape element (Part 4 §19.1.2), read once with the shapetype it
/// names behind it.
pub(crate) struct VmlShape<'a> {
    pub(crate) kind: VmlKind<'a>,
    pub(crate) style: VmlStyle,
    pub(crate) fill: VmlFill,
    pub(crate) stroke: VmlStroke,
}

/// What a VML shape holds, its first of a text box, a text path and a
/// picture.
pub(crate) enum VmlKind<'a> {
    /// `v:textbox` (Part 4 §19.1.2.22), whose story the format reads, and
    /// its inner margins, px: left, top, right, bottom.
    TextBox {
        textbox: &'a RawXmlElement,
        insets: [f64; 4],
    },
    /// `v:textpath` (§19.1.2.23) on a plain-text WordArt shape, as in Word's
    /// text watermark: a line of text stretched across the shape.
    TextPath(VmlTextPath),
    /// `v:imagedata` (§19.1.2.11): the picture the shape shows
    /// ([`imagedata_rel_id`]), drawn as [`VmlShape::picture_style`] says.
    Picture(&'a RawXmlElement),
    Other,
}

/// The line of text a text path (Part 4 §19.1.2.23) sets, and the font of
/// its `style`.
///
/// Declared: only `font-family`, `font-weight` and `font-style` are read,
/// not the `font` shorthand, and not kerning or letter spacing. `fitshape`
/// and `trim` are not read: the text is stretched to its shape, as Word's
/// plain-text WordArt sets it.
#[derive(Clone)]
pub(crate) struct VmlTextPath {
    /// `string`, never empty.
    pub(crate) text: String,
    /// `font-family`: its names separated by semicolons, as a run's font
    /// list is; `None` when it names none.
    pub(crate) font_family: Option<String>,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
}

impl VmlTextPath {
    /// The text path `textpath` sets, `None` when its `string` is empty.
    fn read(textpath: &RawXmlElement) -> Option<Self> {
        let text = decode_xml_entities(raw_attr(textpath, "string").unwrap_or("").trim());
        if text.is_empty() {
            return None;
        }
        let mut path = VmlTextPath {
            text,
            font_family: None,
            bold: false,
            italic: false,
        };
        for part in decode_xml_entities(raw_attr(textpath, "style").unwrap_or("")).split(';') {
            let Some((key, value)) = part.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "font-family" => {
                    let names: Vec<&str> = value
                        .split(',')
                        .map(|name| name.trim().trim_matches(['"', '\'']).trim())
                        .filter(|name| !name.is_empty())
                        .collect();
                    if !names.is_empty() {
                        path.font_family = Some(names.join(";"));
                    }
                }
                "font-weight" => {
                    path.bold = matches!(value, "bold" | "bolder")
                        || value.parse::<u16>().is_ok_and(|w| w >= 500);
                }
                "font-style" => path.italic = matches!(value, "italic" | "oblique"),
                _ => {}
            }
        }
        Some(path)
    }
}

/// The `style` of a shape (Part 4 §19.1.2.19), what this reader reads of it.
pub(crate) struct VmlStyle {
    /// `width` and `height`, px; `None` when absent or unread (see
    /// [`length_px`]).
    pub(crate) size: (Option<f64>, Option<f64>),
    /// `rotation`, degrees clockwise.
    pub(crate) rotation_deg: f64,
    /// `visibility:hidden`.
    pub(crate) hidden: bool,
    /// `v-text-anchor`, where a text box's text stands.
    pub(crate) text_anchor: VmlTextAnchor,
    /// `position`.
    pub(crate) position: VmlPosition,
    /// `left` plus `margin-left`, and `top` plus `margin-top`, px: where an
    /// absolute shape stands from what places it, as in CSS. One unread is 0.
    pub(crate) offset: (f64, f64),
    /// `z-index`, 0 unless a whole number. Below 0 the shape is behind the
    /// text.
    pub(crate) z_index: i64,
    /// `mso-position-horizontal` and `mso-position-horizontal-relative`:
    /// where the shape stands across a WordprocessingML page.
    pub(crate) h: VmlPlace<VmlHBase>,
    /// `mso-position-vertical` and `mso-position-vertical-relative`: where it
    /// stands down the page.
    pub(crate) v: VmlPlace<VmlVBase>,
    /// `mso-wrap-distance-left`, `-top`, `-right` and `-bottom`, px: how far
    /// text that wraps around the shape keeps from it. One unread is 0.
    pub(crate) wrap_distance: [f64; 4],
}

/// `position` (Part 4 §19.1.2.19): in the flow of the text (`static`, the
/// default, and `relative`, moved by `left` and `top`), or apart from it
/// where `left` and `top` put it (`absolute`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VmlPosition {
    Static,
    Relative,
    Absolute,
}

/// Where a shape stands on one axis of a WordprocessingML page (Part 4
/// §19.1.2.19 `mso-position-horizontal` or `mso-position-vertical`, and its
/// `-relative`): in `base`, aligned, or at its offset when `align` is
/// `None`, which `absolute`, the default, gives. `base` is `None` when the
/// style names none, for the reader to take it from elsewhere or to default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VmlPlace<B> {
    pub(crate) align: Option<VmlAlign>,
    pub(crate) base: Option<B>,
}

/// The alignments of `mso-position-horizontal` (left, center, right, inside,
/// outside) and of `mso-position-vertical` (top, center, bottom, inside,
/// outside).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VmlAlign {
    Left,
    Center,
    Right,
    Top,
    Bottom,
    Inside,
    Outside,
}

/// `mso-position-horizontal-relative`: `text`, the default, `margin`, `page`
/// and `char` (Part 4 §19.1.2.19), and the strips of the page's margins
/// Word writes beyond them. The first four are also the values of a
/// WordprocessingML shape's `w10:wrap` `anchorx` (Part 4 §19.3.3.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum VmlHBase {
    #[default]
    Text,
    Margin,
    Page,
    Char,
    LeftMarginArea,
    RightMarginArea,
    InnerMarginArea,
    OuterMarginArea,
}

/// `mso-position-vertical-relative`: `text`, the default, `margin`, `page`
/// and `line` (Part 4 §19.1.2.19), and the strips of the page's margins
/// Word writes beyond them. The first four are also the values of a
/// WordprocessingML shape's `w10:wrap` `anchory` (Part 4 §19.3.3.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum VmlVBase {
    #[default]
    Text,
    Margin,
    Page,
    Line,
    TopMarginArea,
    BottomMarginArea,
    InnerMarginArea,
    OuterMarginArea,
}

impl VmlAlign {
    /// `None` for `absolute`, and for a value it does not know.
    fn read(v: Option<&str>) -> Option<Self> {
        Some(match v? {
            "left" => VmlAlign::Left,
            "center" => VmlAlign::Center,
            "right" => VmlAlign::Right,
            "top" => VmlAlign::Top,
            "bottom" => VmlAlign::Bottom,
            "inside" => VmlAlign::Inside,
            "outside" => VmlAlign::Outside,
            _ => return None,
        })
    }
}

impl VmlHBase {
    /// `None` when `v` is; a value it does not know is `text`.
    pub(crate) fn read(v: Option<&str>) -> Option<Self> {
        Some(match v? {
            "margin" => VmlHBase::Margin,
            "page" => VmlHBase::Page,
            "char" => VmlHBase::Char,
            "left-margin-area" => VmlHBase::LeftMarginArea,
            "right-margin-area" => VmlHBase::RightMarginArea,
            "inner-margin-area" => VmlHBase::InnerMarginArea,
            "outer-margin-area" => VmlHBase::OuterMarginArea,
            _ => VmlHBase::Text,
        })
    }
}

impl VmlVBase {
    /// `None` when `v` is; a value it does not know is `text`.
    pub(crate) fn read(v: Option<&str>) -> Option<Self> {
        Some(match v? {
            "margin" => VmlVBase::Margin,
            "page" => VmlVBase::Page,
            "line" => VmlVBase::Line,
            "top-margin-area" => VmlVBase::TopMarginArea,
            "bottom-margin-area" => VmlVBase::BottomMarginArea,
            "inner-margin-area" => VmlVBase::InnerMarginArea,
            "outer-margin-area" => VmlVBase::OuterMarginArea,
            _ => VmlVBase::Text,
        })
    }
}

/// The `style` keys a shapetype does not pass on (Part 4 §19.1.2.20: "CSS
/// positioning attributes"): where a shape stands, its size, its turn and
/// whether it shows.
const POSITIONING: [&str; 13] = [
    "flip",
    "height",
    "left",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "position",
    "rotation",
    "top",
    "visibility",
    "width",
    "z-index",
];

impl VmlStyle {
    fn read(m: &Merged) -> Self {
        let shape = m.shape.style();
        let shapetype = m.shapetype.map(Source::style).unwrap_or_default();
        // The last declaration of a key counts, as in CSS.
        let find = |decls: &[(String, String)], key: &str| -> Option<String> {
            decls
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        let get = |key: &str| {
            find(&shape, key)
                .or_else(|| find(&shapetype, key).filter(|_| !POSITIONING.contains(&key)))
        };
        let px = |key: &str| get(key).as_deref().and_then(length_px).unwrap_or(0.0);
        VmlStyle {
            size: (
                get("width").as_deref().and_then(length_px),
                get("height").as_deref().and_then(length_px),
            ),
            rotation_deg: get("rotation").as_deref().and_then(degrees).unwrap_or(0.0),
            hidden: get("visibility").as_deref() == Some("hidden"),
            text_anchor: VmlTextAnchor::read(get("v-text-anchor").as_deref()),
            position: match get("position").as_deref() {
                Some("absolute") => VmlPosition::Absolute,
                Some("relative") => VmlPosition::Relative,
                _ => VmlPosition::Static,
            },
            offset: (px("left") + px("margin-left"), px("top") + px("margin-top")),
            z_index: get("z-index").and_then(|z| z.parse().ok()).unwrap_or(0),
            h: VmlPlace {
                align: VmlAlign::read(get("mso-position-horizontal").as_deref()),
                base: VmlHBase::read(get("mso-position-horizontal-relative").as_deref()),
            },
            v: VmlPlace {
                align: VmlAlign::read(get("mso-position-vertical").as_deref()),
                base: VmlVBase::read(get("mso-position-vertical-relative").as_deref()),
            },
            wrap_distance: ["left", "top", "right", "bottom"]
                .map(|side| px(&format!("mso-wrap-distance-{side}"))),
        }
    }
}

/// Where a text box's text stands between its top and bottom (Part 4
/// §19.1.2.19 `v-text-anchor`).
///
/// Declared: the `-center` forms, which centre the text across the box as
/// well, and the `-baseline` forms are read by where they stand alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VmlTextAnchor {
    Top,
    Middle,
    Bottom,
}

impl VmlTextAnchor {
    fn read(v: Option<&str>) -> Self {
        match v {
            Some(v) if v.starts_with("middle") => VmlTextAnchor::Middle,
            Some(v) if v.starts_with("bottom") => VmlTextAnchor::Bottom,
            _ => VmlTextAnchor::Top,
        }
    }
}

/// A shape's fill (Part 4 §19.1.2.5, and `filled` and `fillcolor`,
/// §19.1.2.19).
pub(crate) struct VmlFill {
    /// `on`, else `filled`; true unless one says not. A colour of `none`,
    /// which Word writes for no fill, turns it off.
    pub(crate) on: bool,
    /// `color`, else `fillcolor`, as `#rrggbb`: white unless one names a
    /// colour [`vml_color`] reads.
    pub(crate) color: String,
    /// Whether `color` is one the shape or its shapetype names, not the
    /// default.
    pub(crate) named: bool,
    /// `opacity`, 0 to 1.
    pub(crate) opacity: f64,
}

/// A shape's line (Part 4 §19.1.2.21, and `stroked`, `strokecolor` and
/// `strokeweight`, §19.1.2.19).
///
/// Deviation, declared: the default weight is 0.75 pt, the drawing format's
/// (MS-ODRAW `lineWidth`, 9,525 EMU), not Part 4's 1 pt. A weight of zero
/// draws a hairline, as a DrawingML line does here. The line's dash, its
/// compound style, its opacity and its arrowheads are not read.
pub(crate) struct VmlStroke {
    /// `on`, else `stroked`; true unless one says not. A colour of `none`
    /// turns it off.
    pub(crate) on: bool,
    /// `color`, else `strokecolor`, as `#rrggbb`: black unless one names a
    /// colour [`vml_color`] reads.
    pub(crate) color: String,
    /// `weight`, else `strokeweight` ([`weight_px`]), px.
    pub(crate) width_px: f64,
}

impl<'a> VmlShape<'a> {
    /// Read `elem`, a VML shape element, with the shapetype its `type` names
    /// among `types` behind it.
    pub(crate) fn read(elem: &'a RawXmlElement, types: &VmlShapeTypes<'a>) -> Self {
        let m = Merged {
            shape: Source::Element(elem),
            shapetype: raw_attr(elem, "type").and_then(|t| types.get(t)),
        };
        let is_none = |color: Option<&str>| color.is_some_and(|c| c.trim() == "none");
        let fill_color = m.setting("fill", "color", Some("fillcolor"));
        let stroke_color = m.setting("stroke", "color", Some("strokecolor"));
        let named_fill = fill_color.and_then(vml_color);
        let kind = if let Some(textbox) = m.child("textbox") {
            VmlKind::TextBox {
                textbox,
                insets: insets(raw_attr(textbox, "inset")),
            }
        } else if let Some(textpath) = m.child("textpath") {
            // Declared: WordArt of any other shape type warps its text along
            // its path, which is not drawn.
            match VmlTextPath::read(textpath) {
                Some(path) if m.shape_type() == Some(PLAIN_TEXT) => VmlKind::TextPath(path),
                _ => VmlKind::Other,
            }
        } else if let Some(imagedata) = m.child("imagedata") {
            VmlKind::Picture(imagedata)
        } else {
            VmlKind::Other
        };
        VmlShape {
            kind,
            style: VmlStyle::read(&m),
            fill: VmlFill {
                on: m
                    .setting("fill", "on", Some("filled"))
                    .and_then(truth)
                    .unwrap_or(true)
                    && !is_none(fill_color),
                named: named_fill.is_some(),
                color: named_fill.unwrap_or_else(|| "#FFFFFF".to_string()),
                opacity: m
                    .setting("fill", "opacity", None)
                    .and_then(fraction)
                    .map_or(1.0, |o| o.clamp(0.0, 1.0)),
            },
            stroke: VmlStroke {
                on: m
                    .setting("stroke", "on", Some("stroked"))
                    .and_then(truth)
                    .unwrap_or(true)
                    && !is_none(stroke_color),
                color: stroke_color
                    .and_then(vml_color)
                    .unwrap_or_else(|| "#000000".to_string()),
                width_px: match m
                    .setting("stroke", "weight", Some("strokeweight"))
                    .and_then(weight_px)
                {
                    Some(w) if w > 0.0 => w,
                    Some(_) => DEFAULT_OUTLINE_PX,
                    None => pt_to_px(0.75),
                },
            },
        }
    }

    /// The shape's paint in the shared shape model: its fill and its line,
    /// around its frame's rectangle.
    ///
    /// Deviation, declared: the shape is drawn as its frame's rectangle,
    /// whatever its path; a fill of any `type` (gradient, pattern, tile,
    /// picture) draws as its colour; its shadow (`v:shadow`, Part 4
    /// §19.1.2.18) is not drawn.
    pub(crate) fn paint(&self) -> ShapePaint {
        ShapePaint {
            fill: self
                .fill
                .on
                .then(|| ShapeFill::Solid(css_color(&self.fill.color, self.fill.opacity))),
            outline: self.stroke.on.then(|| ShapeOutline {
                color: self.stroke.color.clone(),
                width_px: self.stroke.width_px,
                ..ShapeOutline::default()
            }),
            ..ShapePaint::default()
        }
    }

    /// How the shape turns on its frame: clockwise by its `rotation` (Part 4
    /// §19.1.2.19), about the frame's centre.
    ///
    /// Deviation, declared: `flip` is not read.
    pub(crate) fn transform(&self) -> Transform {
        Transform {
            rot: self.style.rotation_deg.to_radians(),
            ..Transform::default()
        }
    }

    /// How the picture the shape holds is drawn, in the shared picture
    /// model: cut as its `v:imagedata` says (Part 4 §19.1.2.11: `cropleft`,
    /// `croptop`, `cropright` and `cropbottom`, each a fraction of the
    /// picture, a decimal or 16.16), washed out by its `gain`
    /// ([`washout_alpha`]), with the shape's line over its frame, all
    /// turned as the shape turns ([`VmlShape::transform`]). `None` for a
    /// shape that holds no picture, or shows it whole and upright with no
    /// line, as Word's picture frame (`_x0000_t75`) does.
    ///
    /// Deviation, declared: the shape's fill behind the picture is not
    /// drawn, and neither are the other colour settings of §19.1.2.11.
    pub(crate) fn picture_style(&self) -> Option<Box<PictureStyle>> {
        let VmlKind::Picture(imagedata) = self.kind else {
            return None;
        };
        let cut = |side| raw_attr(imagedata, side).and_then(fraction).unwrap_or(0.0);
        let crop = ImageCrop {
            src: RelativeRect {
                l: cut("cropleft"),
                t: cut("croptop"),
                r: cut("cropright"),
                b: cut("cropbottom"),
            },
            fill: RelativeRect::default(),
        };
        let line = self.stroke.on.then(|| self.stroke.color.clone());
        let line_width_emu = (self.stroke.width_px * EMU_PER_PX).round() as i64;
        PictureStyle::of(
            crop,
            washout_alpha(imagedata),
            line,
            Some(line_width_emu),
            self.transform(),
            None,
            None,
        )
    }
}

/// The opacity a picture draws at whose `v:imagedata` washes it out with
/// its `gain` (Part 4 §19.1.2.11), 0 to 1: the gain when it is below 1, else
/// 1.
///
/// INFERRED, not measured in Word: reading `gain` g and `blacklevel` b as
/// moving each colour channel c to g × (c − ½) + ½ + b, a picture washed out
/// with g below 1 is the picture drawn at opacity g over a grey of level
/// (½ − g/2 + b) / (1 − g). For Word's own washout (g 0.3, b 0.35) that grey
/// is white.
///
/// Deviation, declared: the grey is not drawn. The picture is drawn at g
/// over what lies behind it, which is the white the model asks for only on a
/// white page and for Word's washout. A gain of 1 or more, which raises the
/// contrast, and the black level alone are not drawn.
fn washout_alpha(imagedata: &RawXmlElement) -> f64 {
    raw_attr(imagedata, "gain")
        .and_then(fraction)
        .map_or(1.0, |gain| gain.clamp(0.0, 1.0))
}

/// The relationship id of the picture a `v:imagedata` shows (Part 4
/// §19.1.2.11): its `r:id`, else its `o:relid`. Its `id` with no prefix
/// names the element, not a relationship.
pub(crate) fn imagedata_rel_id(imagedata: &RawXmlElement) -> Option<&str> {
    let prefixed = |local: &str| {
        imagedata
            .attributes
            .iter()
            .find(|(name, _)| name.contains(':') && xml_local_name(name) == local)
            .map(|(_, v)| v.as_str())
    };
    prefixed("id").or_else(|| prefixed("relid"))
}

/// A colour (ST_ColorType, Part 4 §20.1.2.3) as `#rrggbb`: `#` and six hex
/// digits; one of its sixteen named colours, in any case; or a palette
/// entry, a system colour by its CSS name ([`system_color`]). The palette
/// index a colour may carry after it in brackets is dropped: the colour
/// before it is the colour. `None` when unreadable, for the caller's
/// default.
///
/// Declared: more than the type allows is read: `#` and three hex digits,
/// each doubled as in CSS, which documents write; any name CSS and DrawingML
/// give a colour ([`preset_color`], of which the sixteen are a part, with
/// the same values); and six hex digits with no `#`.
pub(crate) fn vml_color(s: &str) -> Option<String> {
    let color = s.split_once('[').map_or(s, |(c, _)| c).trim();
    let is_hex = |h: &str| h.bytes().all(|b| b.is_ascii_hexdigit());
    if let Some(hex) = color.strip_prefix('#') {
        return match hex.len() {
            6 if is_hex(hex) => Some(format!("#{hex}")),
            3 if is_hex(hex) => Some(hex.chars().flat_map(|d| [d, d]).fold(
                "#".to_string(),
                |mut s, d| {
                    s.push(d);
                    s
                },
            )),
            _ => None,
        };
    }
    if color.len() == 6 && is_hex(color) {
        return Some(format!("#{color}"));
    }
    let system = SYSTEM_COLORS
        .iter()
        .find(|(css, _)| css.eq_ignore_ascii_case(color))
        .and_then(|(_, dml)| system_color(dml));
    preset_color(color).or(system).map(|hex| format!("#{hex}"))
}

/// The system colours of a VML palette entry, by their CSS 2 names, each
/// with the DrawingML system colour (§20.1.10.58) that is the same colour.
const SYSTEM_COLORS: [(&str, &str); 28] = [
    ("activeBorder", "activeBorder"),
    ("activeCaption", "activeCaption"),
    ("appWorkspace", "appWorkspace"),
    ("background", "background"),
    ("buttonFace", "btnFace"),
    ("buttonHighlight", "btnHighlight"),
    ("buttonShadow", "btnShadow"),
    ("buttonText", "btnText"),
    ("captionText", "captionText"),
    ("grayText", "grayText"),
    ("highlight", "highlight"),
    ("highlightText", "highlightText"),
    ("inactiveBorder", "inactiveBorder"),
    ("inactiveCaption", "inactiveCaption"),
    ("inactiveCaptionText", "inactiveCaptionText"),
    ("infoBackground", "infoBk"),
    ("infoText", "infoText"),
    ("menu", "menu"),
    ("menuText", "menuText"),
    ("scrollbar", "scrollBar"),
    ("threeDDarkShadow", "3dDkShadow"),
    ("threeDFace", "btnFace"),
    ("threeDHighlight", "btnHighlight"),
    ("threeDLightShadow", "3dLight"),
    ("threeDShadow", "btnShadow"),
    ("window", "window"),
    ("windowFrame", "windowFrame"),
    ("windowText", "windowText"),
];

/// A length (Part 4 §19.1.2.19), px: a number with `cm`, `mm`, `in`, `pt`,
/// `pc` or `px`, a bare number being px.
///
/// Declared: `em` and `ex`, which need the font, a percentage, which needs
/// the size of what holds the shape, and `auto` read as no length.
fn length_px(s: &str) -> Option<f64> {
    let s = s.trim();
    let at = s
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .unwrap_or(s.len());
    let n: f64 = s[..at]
        .trim()
        .parse()
        .ok()
        .filter(|n: &f64| n.is_finite())?;
    match &s[at..] {
        "" | "px" => Some(n),
        "pt" => Some(pt_to_px(n)),
        "pc" => Some(pt_to_px(n * 12.0)),
        "in" => Some(n * 96.0),
        "cm" => Some(n * 96.0 / 2.54),
        "mm" => Some(n * 96.0 / 25.4),
        _ => None,
    }
}

/// A line's weight (Part 4 §19.1.2.19 `strokeweight`, §19.1.2.21 `weight`),
/// px: a length, a bare number being EMU.
fn weight_px(s: &str) -> Option<f64> {
    match s.trim().parse::<f64>() {
        Ok(emu) => Some(emu / EMU_PER_PX).filter(|w| w.is_finite()),
        Err(_) => length_px(s),
    }
}

/// An angle in degrees (Part 4 §19.1.2.19 `rotation`): degrees, or `Nfd`.
fn degrees(s: &str) -> Option<f64> {
    let s = s.trim();
    let deg = match s.strip_suffix("fd") {
        Some(fd) => fd.trim().parse::<f64>().ok()? / 65536.0,
        None => s.parse().ok()?,
    };
    deg.is_finite().then_some(deg)
}

/// A fraction (Part 4 §19.1.2.5 `opacity`): a decimal, a percentage, or
/// `Nf`.
fn fraction(s: &str) -> Option<f64> {
    let s = s.trim();
    let v = if let Some(n) = s.strip_suffix('f') {
        n.trim().parse::<f64>().ok()? / 65536.0
    } else if let Some(n) = s.strip_suffix('%') {
        n.trim().parse::<f64>().ok()? / 100.0
    } else {
        s.parse().ok()?
    };
    v.is_finite().then_some(v)
}

/// ST_TrueFalse (Part 4 §20.1.2.5).
fn truth(s: &str) -> Option<bool> {
    match s.trim() {
        "t" | "true" => Some(true),
        "f" | "false" => Some(false),
        _ => None,
    }
}

/// `v:textbox@inset` (Part 4 §19.1.2.22), px: left, top, right and bottom,
/// separated by commas, or else by spaces. One missing or unread is its
/// default, 0.1 in across and 0.05 in down.
fn insets(raw: Option<&str>) -> [f64; 4] {
    let mut insets = [91_440, 45_720, 91_440, 45_720].map(emu_to_px);
    let Some(raw) = raw else { return insets };
    let values: Vec<&str> = if raw.contains(',') {
        raw.split(',').map(str::trim).collect()
    } else {
        raw.split_whitespace().collect()
    };
    for (inset, value) in insets.iter_mut().zip(values) {
        if let Some(px) = length_px(value) {
            *inset = px;
        }
    }
    insets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::shape::ShapeFill;

    /// Parse one element (and its subtree) from markup.
    fn raw(xml: &str) -> RawXmlElement {
        let mut reader = quick_xml::Reader::from_str(xml);
        loop {
            match reader.read_event().expect("xml") {
                quick_xml::events::Event::Start(e) => {
                    return RawXmlElement::from_reader(&mut reader, &e).expect("element");
                }
                quick_xml::events::Event::Empty(e) => return RawXmlElement::from_empty(&e),
                quick_xml::events::Event::Eof => panic!("no element"),
                _ => {}
            }
        }
    }

    /// `f` of `shape` read with the shapetypes `types` beside it.
    fn shape_with<T>(types: &[&str], shape: &str, f: impl FnOnce(&VmlShape) -> T) -> T {
        let types: Vec<RawXmlElement> = types.iter().map(|t| raw(t)).collect();
        let shape = raw(shape);
        f(&VmlShape::read(&shape, &VmlShapeTypes::new(&types)))
    }

    fn close(got: f64, want: f64) -> bool {
        (got - want).abs() < 1e-9
    }

    /// Part 4 §19.1.2.19: a length is a number with `cm`, `mm`, `in`, `pt`,
    /// `pc` or `px`, a bare number being px.
    #[test]
    fn style_lengths_read_each_unit_as_px() {
        let width = |w: &str| {
            shape_with(&[], &format!(r#"<v:shape style="width:{w}"/>"#), |s| {
                s.style.size.0
            })
        };
        for (w, px) in [
            ("1in", 96.0),
            ("2.54cm", 96.0),
            ("25.4mm", 96.0),
            ("72pt", 96.0),
            ("6pc", 96.0),
            ("96px", 96.0),
            ("96", 96.0),
            (".75pt", 1.0),
            ("0", 0.0),
        ] {
            let got = width(w).unwrap_or_else(|| panic!("{w} is read"));
            assert!(close(got, px), "{w}: {got} px, not {px}");
        }
        for unread in ["50%", "auto", "2em", "3ex", "wide", ""] {
            assert_eq!(width(unread), None, "{unread:?}");
        }
    }

    /// Part 4 §20.1.2.3: a hex colour, a named one or a palette entry, with
    /// the palette index after it dropped.
    #[test]
    fn colours_drop_their_palette_index_and_resolve_names() {
        assert_eq!(vml_color("#4f81bd [3204]").as_deref(), Some("#4f81bd"));
        assert_eq!(vml_color("white [3212]").as_deref(), Some("#FFFFFF"));
        assert_eq!(vml_color("buttonFace").as_deref(), Some("#F0F0F0"));
        assert_eq!(vml_color("buttonFace [67]").as_deref(), Some("#F0F0F0"));
        assert_eq!(vml_color("Silver").as_deref(), Some("#C0C0C0"));
        assert_eq!(
            vml_color("#ff9").as_deref(),
            Some("#ffff99"),
            "CSS's short form"
        );
        assert_eq!(
            vml_color("C0C0C0").as_deref(),
            Some("#C0C0C0"),
            "declared: hex with no #"
        );
        for unread in ["wheatish", "fill lighten(51)", "#12345", "[67]", ""] {
            assert_eq!(vml_color(unread), None, "{unread:?}");
        }
    }

    /// Part 4 §19.1.2.19: a shape is filled in white and outlined in black
    /// unless it says otherwise.
    #[test]
    fn a_shape_that_sets_no_paint_is_filled_white_and_outlined_black() {
        shape_with(&[], "<v:rect/>", |s| {
            assert_eq!(
                (s.fill.on, s.fill.color.as_str(), s.fill.opacity),
                (true, "#FFFFFF", 1.0)
            );
            assert_eq!((s.stroke.on, s.stroke.color.as_str()), (true, "#000000"));
            assert!(close(s.stroke.width_px, 1.0), "0.75 pt, not Part 4's 1 pt");
        });
    }

    /// §19.1.2.20: a shape takes what it does not set from the shapetype it
    /// names: one beside it, or else Word's standard one.
    #[test]
    fn a_picture_frame_type_turns_the_fill_off() {
        let shape = r##"<v:shape type="#_x0000_t75"/>"##;
        let own_t75 = r##"<v:shapetype id="_x0000_t75" filled="f"/>"##;
        shape_with(&[own_t75], shape, |s| {
            assert_eq!(
                (s.fill.on, s.stroke.on),
                (false, true),
                "the type beside it"
            )
        });
        shape_with(&[], shape, |s| {
            assert_eq!(
                (s.fill.on, s.stroke.on),
                (false, false),
                "Word's standard type"
            )
        });
        shape_with(&[], r##"<v:shape type="#_x0000_t75" filled="t"/>"##, |s| {
            assert_eq!(
                (s.fill.on, s.stroke.on),
                (true, false),
                "the shape's own setting wins"
            )
        });
        shape_with(&[], r##"<v:shape type="#_x0000_t202"/>"##, |s| {
            assert_eq!((s.fill.on, s.stroke.on), (true, true))
        });
    }

    /// §19.1.2.20: a shapetype does not pass on where a shape stands, how big
    /// it is, how it turns or whether it shows.
    #[test]
    fn a_shapetype_does_not_pass_on_its_size() {
        let shapetype = r##"<v:shapetype id="box" style="width:100pt;height:50pt;rotation:45;visibility:hidden;v-text-anchor:middle;position:absolute;margin-left:9pt;top:9pt;z-index:-1"/>"##;
        shape_with(&[shapetype], r##"<v:shape type="#box"/>"##, |s| {
            assert_eq!(s.style.size, (None, None));
            assert_eq!(s.style.rotation_deg, 0.0);
            assert!(!s.style.hidden);
            assert_eq!(
                (s.style.position, s.style.offset, s.style.z_index),
                (VmlPosition::Static, (0.0, 0.0), 0)
            );
            assert_eq!(
                s.style.text_anchor,
                VmlTextAnchor::Middle,
                "where the text stands is passed on"
            );
        });
    }

    /// §19.1.2.19: where a shape stands. It is in the flow of the text, at
    /// no offset, at its base's start, from no base it names, and keeps no
    /// distance from text, unless it says otherwise.
    #[test]
    fn a_shape_reads_where_it_stands_and_how_far_text_keeps_from_it() {
        shape_with(&[], "<v:shape/>", |s| {
            assert_eq!(s.style.position, VmlPosition::Static);
            assert_eq!((s.style.offset, s.style.z_index), ((0.0, 0.0), 0));
            assert_eq!(
                s.style.h,
                VmlPlace {
                    align: None,
                    base: None
                }
            );
            assert_eq!(
                s.style.v,
                VmlPlace {
                    align: None,
                    base: None
                }
            );
            assert_eq!(s.style.wrap_distance, [0.0; 4]);
        });
        let style =
            "position:absolute;left:3pt;margin-left:6pt;margin-top:-1.5pt;z-index:-251658240;\
            mso-position-horizontal:center;mso-position-horizontal-relative:left-margin-area;\
            mso-position-vertical:absolute;mso-position-vertical-relative:line;\
            mso-wrap-distance-left:9pt;mso-wrap-distance-bottom:3pt";
        shape_with(&[], &format!(r#"<v:shape style="{style}"/>"#), |s| {
            assert_eq!(s.style.position, VmlPosition::Absolute);
            assert!(
                close(s.style.offset.0, 12.0) && close(s.style.offset.1, -2.0),
                "left plus margin-left, as in CSS: {:?}",
                s.style.offset
            );
            assert_eq!(s.style.z_index, -251658240);
            assert_eq!(
                s.style.h,
                VmlPlace {
                    align: Some(VmlAlign::Center),
                    base: Some(VmlHBase::LeftMarginArea)
                }
            );
            assert_eq!(
                s.style.v,
                VmlPlace {
                    align: None,
                    base: Some(VmlVBase::Line)
                }
            );
            assert!(close(s.style.wrap_distance[0], 12.0) && close(s.style.wrap_distance[3], 4.0));
            assert_eq!(
                (s.style.wrap_distance[1], s.style.wrap_distance[2]),
                (0.0, 0.0)
            );
        });
        let position = |v: &str| {
            shape_with(&[], &format!(r#"<v:shape style="position:{v}"/>"#), |s| {
                s.style.position
            })
        };
        assert_eq!(position("relative"), VmlPosition::Relative);
        assert_eq!(position("static"), VmlPosition::Static);
    }

    /// §19.1.2.19 `rotation` in degrees, or in §19.1.2.4's `fd` units, a
    /// 65,536th of a degree.
    #[test]
    fn a_rotation_in_fd_is_a_65536th_of_a_degree() {
        let turn = |v: &str| {
            shape_with(&[], &format!(r#"<v:shape style="rotation:{v}"/>"#), |s| {
                s.style.rotation_deg
            })
        };
        assert!(
            (turn("-2050306fd") + 31.29).abs() < 0.005,
            "{}",
            turn("-2050306fd")
        );
        assert_eq!(turn("315"), 315.0);
    }

    #[test]
    fn visibility_hidden_hides_a_shape() {
        let hidden = |v: &str| {
            shape_with(&[], &format!(r#"<v:shape style="visibility:{v}"/>"#), |s| {
                s.style.hidden
            })
        };
        assert!(hidden("hidden"));
        assert!(!hidden("visible"));
    }

    /// §19.1.2.5 and §19.1.2.21: the fill and stroke elements override the
    /// shape's own attributes.
    #[test]
    fn fill_and_stroke_elements_override_the_shapes_attributes() {
        let shape = r##"<v:shape fillcolor="red" filled="f" strokecolor="red" strokeweight="1pt"><v:fill on="t" color="#00ff00" opacity="52429f"/><v:stroke color="blue" weight="2pt"/></v:shape>"##;
        shape_with(&[], shape, |s| {
            assert_eq!((s.fill.on, s.fill.color.as_str()), (true, "#00ff00"));
            assert!((s.fill.opacity - 0.8).abs() < 1e-4, "16.16 fixed point");
            assert_eq!(s.stroke.color, "#0000FF");
            assert!(close(s.stroke.width_px, 8.0 / 3.0));
        });
        shape_with(
            &[],
            r#"<v:shape stroked="t"><v:stroke on="f"/></v:shape>"#,
            |s| assert!(!s.stroke.on),
        );
    }

    /// §19.1.2.19 `strokeweight`: a bare number is EMU.
    #[test]
    fn a_stroke_weight_reads_a_bare_number_as_emu_and_zero_as_a_hairline() {
        let width = |v: &str| {
            shape_with(&[], &format!(r#"<v:shape strokeweight="{v}"/>"#), |s| {
                s.stroke.width_px
            })
        };
        assert!(close(width("4pt"), 16.0 / 3.0));
        assert!(close(width("12700"), 12700.0 / 9525.0), "1 pt in EMU");
        assert_eq!(width("0"), 1.0, "a hairline");
    }

    #[test]
    fn a_colour_of_none_paints_nothing() {
        let off = r#"<v:shape fillcolor="none" strokecolor="none"/>"#;
        shape_with(&[], off, |s| {
            assert_eq!((s.fill.on, s.stroke.on), (false, false))
        });
    }

    #[test]
    fn its_paint_is_a_solid_fill_and_line_around_its_frame() {
        let shape = r##"<v:rect fillcolor="#ff9" strokecolor="black [3213]" strokeweight="2.5pt"><v:fill opacity=".5"/></v:rect>"##;
        shape_with(&[], shape, |s| {
            let paint = s.paint();
            assert_eq!(
                paint.fill,
                Some(ShapeFill::Solid("rgba(255,255,153,0.500)".into()))
            );
            let line = paint.outline.as_ref().expect("a line");
            assert_eq!(line.color, "#000000");
            assert!(close(line.width_px, 10.0 / 3.0));
            assert_eq!(paint.geometry, None, "the frame's rectangle");
        });
        shape_with(&[], r#"<v:rect filled="f" stroked="f"/>"#, |s| {
            assert_eq!(s.paint(), ShapePaint::default())
        });
    }

    #[test]
    fn a_shape_is_what_it_holds() {
        let typed = |types: &[&str], shape: &str| {
            shape_with(types, shape, |s| match s.kind {
                VmlKind::TextBox { .. } => "text box",
                VmlKind::TextPath(_) => "text path",
                VmlKind::Picture(_) => "picture",
                VmlKind::Other => "other",
            })
        };
        let kind = |inner: &str| typed(&[], &format!("<v:shape>{inner}</v:shape>"));
        assert_eq!(kind("<v:textbox/>"), "text box");
        // Plain-text WordArt is shape type 136, named by the shape, by its
        // shapetype or by Word's id for it.
        let art = |attrs: &str, string: &str| format!(r#"<v:shape {attrs}><v:textpath string="{string}"/></v:shape>"#);
        assert_eq!(typed(&[], &art(r##"type="#_x0000_t136""##, "DRAFT")), "text path");
        assert_eq!(typed(&[], &art(r#"o:spt="136""#, "DRAFT")), "text path");
        assert_eq!(typed(&[r#"<v:shapetype id="art" o:spt="136"/>"#], &art(r##"type="#art""##, "DRAFT")), "text path");
        assert_eq!(typed(&[], &art(r##"type="#_x0000_t144""##, "DRAFT")), "other", "warped WordArt");
        assert_eq!(kind(r#"<v:textpath string="DRAFT"/>"#), "other", "no shape type");
        assert_eq!(typed(&[], &art(r##"type="#_x0000_t136""##, " ")), "other", "no text");
        assert_eq!(kind(r#"<v:imagedata r:id="rId1"/>"#), "picture");
        assert_eq!(
            kind(r#"<v:imagedata r:id="rId1"/><o:signatureline issignatureline="t"/>"#),
            "picture",
            "a signature line shows its preview"
        );
        assert_eq!(kind("<v:stroke/>"), "other");
    }

    /// §19.1.2.11: a picture is cut by a fraction of itself on each side,
    /// written as a decimal or in 16.16; Word's picture frame draws no line,
    /// and a shape that strokes draws its line over the frame.
    #[test]
    fn a_picture_is_cropped_and_lined_as_its_shape_says() {
        let style = |attrs: &str, image: &str| {
            shape_with(
                &[],
                &format!(
                    r##"<v:shape type="#_x0000_t75"{attrs}><v:imagedata r:id="rId1"{image}/></v:shape>"##
                ),
                |s| s.picture_style(),
            )
        };
        assert_eq!(style("", ""), None, "whole, no line");
        let cut = style(
            "",
            r#" cropleft="16384f" croptop=".1" cropright="10%" cropbottom="0""#,
        )
        .expect("a crop");
        assert_eq!(cut.outline, None);
        let src = cut.crop.expect("a crop").src;
        assert!(close(src.l, 0.25) && close(src.t, 0.1) && close(src.r, 0.1) && close(src.b, 0.0));
        let lined =
            style(r#" stroked="t" strokecolor="red" strokeweight="2pt""#, "").expect("a line");
        let line = lined.outline.expect("a line");
        assert_eq!(line.color, "#FF0000");
        assert!(close(line.width_px, 8.0 / 3.0));
        assert_eq!(lined.crop, None);
        assert_eq!(
            shape_with(&[], r#"<v:shape><v:textbox/></v:shape>"#, |s| s
                .picture_style()),
            None,
            "no picture"
        );
    }

    /// §19.1.2.22 `inset`: left, top, right, bottom, by commas or else by
    /// spaces, a missing one being its default.
    #[test]
    fn text_box_insets_keep_their_defaults_for_missing_values() {
        let insets = |attr: &str| {
            shape_with(
                &[],
                &format!("<v:shape><v:textbox{attr}/></v:shape>"),
                |s| match s.kind {
                    VmlKind::TextBox { insets, .. } => insets,
                    _ => panic!("a text box"),
                },
            )
        };
        let near =
            |got: [f64; 4], want: [f64; 4]| got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-9);
        let default = [9.6, 4.8, 9.6, 4.8];
        assert!(near(insets(""), default), "0.1 and 0.05 inch");
        assert_eq!(insets(r#" inset="0,0,0,0""#), [0.0; 4]);
        assert!(near(
            insets(r#" inset="32pt,35pt,,""#),
            [32.0 * 4.0 / 3.0, 35.0 * 4.0 / 3.0, 9.6, 4.8]
        ));
        assert!(
            near(
                insets(r#" inset="20pt, 30pt""#),
                [20.0 * 4.0 / 3.0, 40.0, 9.6, 4.8]
            ),
            "a space after a comma"
        );
        assert!(near(
            insets(r#" inset="1mm 2mm 3mm 4mm""#),
            [1.0, 2.0, 3.0, 4.0].map(|mm| mm * 96.0 / 25.4)
        ));
    }

    #[test]
    fn imagedata_names_its_picture_by_r_id_else_o_relid() {
        let rel = |attrs: &str| {
            imagedata_rel_id(&raw(&format!("<v:imagedata {attrs}/>"))).map(str::to_owned)
        };
        assert_eq!(
            rel(r#"r:id="rId4" o:relid="rId5""#).as_deref(),
            Some("rId4")
        );
        assert_eq!(rel(r#"id="img1" o:relid="rId5""#).as_deref(), Some("rId5"));
        assert_eq!(rel(r#"id="img1""#), None);
    }
}
