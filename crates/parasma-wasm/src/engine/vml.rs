//! The VML reader (ECMA-376 Part 4 §19.1, the drawing markup of Word's
//! legacy shapes, pictures and watermarks and of Excel's comment boxes).
//! [`VmlShape::read`] reads one shape element once, with the shapetype it
//! names behind it (§19.1.2.20): what it holds ([`VmlKind`]), its `style`
//! (§19.1.2.19), its outline ([`VmlGeometry`]), its fill (§19.1.2.5), its
//! stroke (§19.1.2.21) and its shadow (§19.1.2.18), and [`VmlShape::paint`]
//! gives the paint they make in the shared shape model.
//! It names no format's types: a format reads what the shape holds (a text
//! box's story, a picture's relationship) and places it.
//!
//! Numbers are as Part 4 writes them: a length is CSS's; a fraction may be
//! 16.16 fixed point, `Nf` being N / 65,536 (§19.1.2.5 `opacity`); an angle
//! written `Nfd` is in §19.1.2.4's `fd` units, N / 65,536 of a degree.

use std::collections::HashMap;

use ooxml_xml::{RawXmlElement, RawXmlNode};

use super::color::{css_color, preset_color, system_color};
use super::effect::{Effects, OuterShadow};
use super::geom::{connector_path, open_path_ends, preset_outline, Insets, Outline, ShapePath};
use super::images::{picture_outline, ImageCrop, PictureStyle, RelativeRect};
use super::raw_xml::{decode_xml_entities, elements, raw_attr, raw_children, xml_local_name};
use super::shape::{
    EndSize, LineEnd, LineEnds, ShapeFill, ShapeOutline, ShapePaint, DEFAULT_OUTLINE_PX,
};
use super::transform::{EmuBox, Transform};
use super::units::{length_px, pt_to_px, px_to_emu, EMU_PER_PX};

/// The shapetypes a shape may name by its `type` (Part 4 §19.1.2.20): the
/// ones it is given, by id, then Word's standard one for a `#_x0000_tN`
/// they do not hold.
pub(crate) struct VmlShapeTypes<'a> {
    by_id: HashMap<&'a str, &'a RawXmlElement>,
}

impl<'a> VmlShapeTypes<'a> {
    /// The `v:shapetype` elements among `elems` and in the groups among them
    /// (Part 4 §19.1.2.7).
    pub(crate) fn new(elems: impl IntoIterator<Item = &'a RawXmlElement>) -> Self {
        fn collect<'a>(elem: &'a RawXmlElement, by_id: &mut HashMap<&'a str, &'a RawXmlElement>) {
            match xml_local_name(&elem.name) {
                "shapetype" => by_id.extend(raw_attr(elem, "id").map(|id| (id, elem))),
                "group" => elements(elem).for_each(|e| collect(e, by_id)),
                _ => {}
            }
        }
        let mut by_id = HashMap::new();
        elems.into_iter().for_each(|e| collect(e, &mut by_id));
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

/// Word's shape type for a straight connector, a line from its frame's one
/// corner to the other (MS-ODRAW `msosptStraightConnector1`).
const STRAIGHT_CONNECTOR: u32 = 32;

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

/// The `id` of the shape the text box of `shape` goes on in
/// (`mso-next-textbox`), which its own style (Part 4 §19.1.2.19) or its
/// `v:textbox`'s (§19.1.2.22) names as `#id`.
pub(crate) fn next_textbox(shape: &RawXmlElement) -> Option<String> {
    let shape = Source::Element(shape);
    let textbox = shape.child("textbox").map(Source::Element);
    let next = |of: Source| of.style().into_iter().rev().find(|(k, _)| k == "mso-next-textbox");
    let (_, id) = textbox.and_then(next).or_else(|| next(shape))?;
    Some(id.trim_start_matches('#').to_owned())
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

    /// Its coordinate space (`coordorigin`, `coordsize`, Part 4 §19.1.2.19): the
    /// top left corner, 0,0 unless it says so, and the size, 1000 by 1000. Word
    /// leaves out a number that is 0, as in `,1440`.
    fn coordinate_space(&self) -> ((f64, f64), (f64, f64)) {
        let pair = |name, default: f64| {
            let written = self.each().find_map(|s| s.attr(name)).unwrap_or("");
            let mut nums = written.split(',').map(|n| n.trim().parse::<f64>().ok());
            let mut next = || nums.next().flatten().filter(|n| n.is_finite()).unwrap_or(default);
            (next(), next())
        };
        (pair("coordorigin", 0.0), pair("coordsize", 1000.0))
    }
}

/// One VML shape element (Part 4 §19.1.2), read once with the shapetype it
/// names behind it.
pub(crate) struct VmlShape<'a> {
    pub(crate) kind: VmlKind<'a>,
    pub(crate) style: VmlStyle,
    /// Its outline, `None` for a path this reader does not draw.
    pub(crate) geometry: Option<VmlGeometry>,
    pub(crate) fill: VmlFill,
    pub(crate) stroke: VmlStroke,
    pub(crate) shadow: Option<VmlShadow>,
}

/// The outline of a shape, as the shared preset of its frame draws it
/// ([`VmlGeometry::outline`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum VmlGeometry {
    /// `v:rect` (Part 4 §19.1.2.16), or a shape whose path is its frame.
    Rect,
    /// `v:roundrect` (§19.1.2.17): its corners rounded by `arcsize`, a
    /// fraction of half the frame's shorter side.
    RoundRect { arcsize: f64 },
    /// `v:oval` (§19.1.2.13).
    Oval,
    /// A straight line across the frame: a `v:line` (§19.1.2.12), from the
    /// corner its `from` names to the one its `to` names, or a straight
    /// connector, from the top left corner to the bottom right. `reversed`
    /// says, across and down, whether it runs back from the far side.
    Line { reversed: (bool, bool) },
}

impl VmlGeometry {
    /// The outline in a frame `w` by `h` px, in the frame's own px: the
    /// DrawingML preset of the same outline (`rect`, `roundRect`, `ellipse`;
    /// §20.1.9.18), so a legacy rectangle and a DrawingML one are one path.
    /// A rounded rectangle's `arcsize` a is the preset's `adj` of a × 50,000:
    /// both are fractions of the shorter side, the one of its half.
    ///
    /// Deviation, declared: the text of an oval and of a rounded rectangle
    /// stands in the text rectangle of the preset too, where Part 4 §19.1.2.14
    /// (`textboxrect`) names the whole frame for a shape that says nothing.
    /// Word writes one shape in both forms, and the `textboxrect` it writes for
    /// others is that of their presets. The attribute itself is not read: Word
    /// writes it for shapes whose path this reader does not draw, and their
    /// text stands in the frame that is drawn for them.
    pub(crate) fn outline(self, (w, h): (f64, f64)) -> Option<Outline> {
        match self {
            VmlGeometry::Rect => preset_outline("rect", w, h, &[]),
            VmlGeometry::RoundRect { arcsize } => preset_outline(
                "roundRect",
                w,
                h,
                &[("adj".to_owned(), arcsize.clamp(0.0, 1.0) * 50_000.0)],
            ),
            VmlGeometry::Oval => preset_outline("ellipse", w, h, &[]),
            VmlGeometry::Line { reversed: (x, y) } => {
                let cmds = connector_path("line", &[], (w, h), (x, y));
                Some(Outline { paths: vec![ShapePath { cmds, fill: None, stroke: true }], text: Insets::default() })
            }
        }
    }
}

/// A shape's shadow (Part 4 §19.1.2.18): a copy of the shape cast behind it,
/// `offset` away, in its colour at its opacity.
///
/// Deviation, declared: a shadow casts only when its `on` says so, against
/// Part 4's default of true. The drawing format's own default is off
/// (MS-ODRAW `fShadow`), and Word writes `on="t"` on the shadows it shows
/// and keeps the settings of one turned off without it. Not measured.
///
/// Declared: the shadow is drawn as `single`, whatever its `type`; its
/// `matrix`, `origin`, `obscured`, and the second shadow of `color2` and
/// `offset2` are not read. Not measured in Word: its offset falls on the
/// page as written, whatever the shape's turn.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VmlShadow {
    /// `color`, as `#rrggbb`: grey (128, 128, 128) unless it names a colour
    /// [`vml_color`] reads.
    pub(crate) color: String,
    /// `opacity`, 0 to 1.
    pub(crate) opacity: f64,
    /// `offset`, across and down: 2 pt each unless it says otherwise.
    pub(crate) offset: [ShadowOffset; 2],
}

/// How far a shadow falls on one axis (Part 4 §19.1.2.18 `offset`): a
/// length, px, or a fraction of the shape's size on that axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ShadowOffset {
    Px(f64),
    Share(f64),
}

impl VmlShadow {
    /// The shape's shadow, `None` when it casts none.
    fn read(m: &Merged) -> Option<Self> {
        if m.setting("shadow", "on", None).and_then(truth) != Some(true) {
            return None;
        }
        let two_pt = ShadowOffset::Px(pt_to_px(2.0));
        let mut offset = [two_pt; 2];
        if let Some(written) = m.setting("shadow", "offset", None) {
            // Declared: a part left empty, or left out, is its default.
            for (axis, part) in offset.iter_mut().zip(written.split(',')) {
                let part = part.trim();
                *axis = match part.strip_suffix('%') {
                    Some(pct) => pct
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|p| p.is_finite())
                        .map(|p| ShadowOffset::Share(p / 100.0)),
                    None => length_px(part)
                        .filter(|_| !part.is_empty())
                        .map(ShadowOffset::Px),
                }
                .unwrap_or(two_pt);
            }
        }
        Some(VmlShadow {
            color: m
                .setting("shadow", "color", None)
                .and_then(vml_color)
                .unwrap_or_else(|| "#808080".to_string()),
            opacity: m
                .setting("shadow", "opacity", None)
                .and_then(fraction)
                .map_or(1.0, |o| o.clamp(0.0, 1.0)),
            offset,
        })
    }

    /// The shadow in the shared model, cast by a shape `w` by `h` px; `None`
    /// when it lies exactly under the shape.
    fn cast(&self, (w, h): (f64, f64)) -> Option<OuterShadow> {
        let along = |offset: ShadowOffset, size: f64| match offset {
            ShadowOffset::Px(px) => px,
            ShadowOffset::Share(share) => share * size,
        };
        let (dx, dy) = (along(self.offset[0], w), along(self.offset[1], h));
        (dx != 0.0 || dy != 0.0).then(|| OuterShadow {
            color: css_color(&self.color, self.opacity),
            dx,
            dy,
            blur: 0.0,
        })
    }
}

/// A horizontal rule (Part 4 §19.1.2.16 `o:hr`, and the `o:hr` attributes
/// of every shape element): a bar a paragraph sets alone across its line,
/// its height its style's, its width taken from the line it is laid in.
///
/// Its `o:hrpct` is the drawing format's `pctHR` (MS-ODRAW §2.3.4.23), from
/// which its unit, tenths of a percent, and its range, up to 100 %, are
/// taken; not measured in Word. A rule that names none spans the whole
/// line, the format's default. Declared: one of 0 or past 100 % spans the
/// whole line too, the share is of the line's text width, not of the page's
/// width Part 4 and the format name, and a rule is drawn flat in its fill
/// colour, without the shading `o:hrnoshade` turns off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VmlRule {
    /// The share of the line's width it spans (`o:hrpct`), above 0 to 1:
    /// all of it when it names none, 0 or more than all.
    pub(crate) share: f64,
    /// Where it stands in the width it leaves (`o:hralign`, ST_HrAlign,
    /// §19.2.3.16): 0 at the left, the default, 0.5 centred, 1 at the right.
    pub(crate) lead: f64,
}

impl VmlRule {
    /// The rule the shape is, `None` unless its `o:hr` says it is one.
    fn read(m: &Merged) -> Option<Self> {
        let attr = |name| m.each().find_map(|s| s.attr(name)).map(str::trim);
        if attr("hr").and_then(truth) != Some(true) {
            return None;
        }
        Some(VmlRule {
            share: attr("hrpct").and_then(|p| tenths_of_a_percent(p, 1.0)).unwrap_or(1.0),
            lead: match attr("hralign") {
                Some("center") => 0.5,
                Some("right") => 1.0,
                _ => 0.0,
            },
        })
    }
}

/// How the lines of a VML text box run: the `layout-flow` of its style, or
/// `mso-layout-flow-alt`, which stands in for it where they go up (Part 4
/// §19.1.2.22).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum VmlFlow {
    #[default]
    Horizontal,
    HorizontalIdeographic,
    Vertical,
    VerticalIdeographic,
    BottomToTop,
}

impl VmlFlow {
    fn of(style: &[(String, String)]) -> Self {
        let last = |key: &str| style.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        match (last("mso-layout-flow-alt"), last("layout-flow")) {
            (Some("bottom-to-top"), _) => VmlFlow::BottomToTop,
            (_, Some("horizontal-ideographic")) => VmlFlow::HorizontalIdeographic,
            (_, Some("vertical")) => VmlFlow::Vertical,
            (_, Some("vertical-ideographic")) => VmlFlow::VerticalIdeographic,
            _ => VmlFlow::Horizontal,
        }
    }
}

/// What a VML shape holds, its first of a text box, a text path and a
/// picture; or what it is, a horizontal rule; or nothing but its outline.
pub(crate) enum VmlKind<'a> {
    /// `v:textbox` (Part 4 §19.1.2.22) holding a story, its `txbxContent`
    /// (§14.9.1), which the format reads; its inner margins;
    /// whether its style says `mso-fit-shape-to-text`,
    /// that the shape stretches to fit its text, which the format lays out
    /// to know how far; and how its lines run. A `v:textbox` holding no story, as Word writes one
    /// on a plain shape, makes no text box: the shape is what else it holds or
    /// is. Word writes one so on a box linked to the box before it too, which
    /// the format gives an empty story before it is read here.
    TextBox {
        story: &'a RawXmlElement,
        insets: Insets,
        fit_to_text: bool,
        flow: VmlFlow,
    },
    /// `v:textpath` (§19.1.2.23) on a plain-text WordArt shape, as in Word's
    /// text watermark: a line of text stretched across the shape.
    TextPath(VmlTextPath),
    /// `v:imagedata` (§19.1.2.11): the picture the shape shows
    /// ([`imagedata_rel_id`]), drawn as [`VmlShape::picture_style`] says.
    Picture(&'a RawXmlElement),
    /// A horizontal rule (`o:hr`).
    Rule(VmlRule),
    /// `v:group` (§19.1.2.7): the coordinate space the shapes in it stand in, one
    /// unit of it taken for a px, as a bare number in their styles is
    /// ([`VmlStyle::frame`]).
    Group(EmuBox),
    /// None of them: a shape that draws its outline, if this reader draws it
    /// ([`VmlShape::geometry`]), or warped WordArt, which draws nothing here.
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
    /// How the shape turns on its frame: mirrored by its `flip`, across (`x`)
    /// and down (`y`), then turned clockwise by its `rotation`, about the
    /// frame's centre.
    ///
    /// Declared, not measured in Word: the flip comes before the turn, as a
    /// DrawingML shape's does (`a:xfrm`, §20.1.7.6). Part 4 does not order
    /// them.
    pub(crate) turn: Transform,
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
    /// `mso-width-percent` and `mso-width-relative`, and
    /// `mso-height-percent` and `mso-height-relative`: the shape's width and
    /// height as shares of boxes of a WordprocessingML page, `None` on an
    /// axis whose percent is 0, absent or not read.
    pub(crate) relative_size: (Option<VmlShare<VmlHBase>>, Option<VmlShare<VmlVBase>>),
}

/// A shape's width or height as a share of a box of a WordprocessingML page:
/// `mso-width-percent` or `mso-height-percent`, in tenths of a percent, of
/// the box `mso-width-relative` or `mso-height-relative` names. Nothing in
/// Part 4 names these keys. They are Office's VML spelling of the drawing
/// format's `pctHoriz`, `pctVert`, `sizerelh` and `sizerelv` (MS-ODRAW
/// §2.3.5.1, §2.3.5.2, §2.3.5.5, §2.3.5.6), from which their unit and range
/// (0 to 1000 %, read only above 0) are taken; a percent out of that range
/// is not read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VmlShare<B> {
    /// The share, 1 for the whole box.
    pub(crate) fraction: f64,
    /// The box: `margin`, `page` or one of the margin strips, as the
    /// position keys name them (`VmlHBase::read`, `VmlVBase::read`). `None`
    /// when the style names none, for the reader to default.
    pub(crate) base: Option<B>,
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
            turn: Transform {
                rot: get("rotation").as_deref().and_then(degrees).unwrap_or(0.0).to_radians(),
                flip_h: get("flip").is_some_and(|f| f.contains('x')),
                flip_v: get("flip").is_some_and(|f| f.contains('y')),
            },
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
            relative_size: (
                share(&get, "width").map(|fraction| VmlShare {
                    fraction,
                    base: VmlHBase::read(get("mso-width-relative").as_deref()),
                }),
                share(&get, "height").map(|fraction| VmlShare {
                    fraction,
                    base: VmlVBase::read(get("mso-height-relative").as_deref()),
                }),
            ),
        }
    }

    /// Its frame before it turns, where it stands in the group it is in, `None`
    /// when it has no width or no height.
    ///
    /// Declared: a length with a unit of its own counts there as the px it is.
    /// Word writes bare numbers, which are in the units of the group.
    pub(crate) fn frame(&self) -> Option<EmuBox> {
        let (Some(w), Some(h)) = self.size else { return None };
        Some(emu_box(self.offset, (w, h)))
    }
}

/// The box at `(x, y)` of the size `(w, h)`, px.
fn emu_box((x, y): (f64, f64), (w, h): (f64, f64)) -> EmuBox {
    let [off_x, off_y, ext_cx, ext_cy] = [x, y, w, h].map(px_to_emu);
    EmuBox { off_x, off_y, ext_cx, ext_cy }
}

/// `mso-{side}-percent`, `side` being `width` or `height`, as a fraction:
/// tenths of a percent, read from above 0 to 1000 % ([`VmlShare`]).
fn share(get: &impl Fn(&str) -> Option<String>, side: &str) -> Option<f64> {
    tenths_of_a_percent(&get(&format!("mso-{side}-percent"))?, 10.0)
}

/// A share the drawing format writes in tenths of a percent (MS-ODRAW
/// §2.3.4.23 `pctHR`, §2.3.5.1 `pctHoriz`), as a fraction, 1 for the whole:
/// `None` unless it is a number above 0 and no more than `most`.
fn tenths_of_a_percent(written: &str, most: f64) -> Option<f64> {
    let fraction = written.trim().parse::<f64>().ok()? / 1000.0;
    (fraction > 0.0 && fraction <= most).then_some(fraction)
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
/// compound style and its opacity are not read.
pub(crate) struct VmlStroke {
    /// `on`, else `stroked`; true unless one says not. A colour of `none`
    /// turns it off.
    pub(crate) on: bool,
    /// `color`, else `strokecolor`, as `#rrggbb`: black unless one names a
    /// colour [`vml_color`] reads.
    pub(crate) color: String,
    /// `weight`, else `strokeweight` ([`weight_px`]), px.
    pub(crate) width_px: f64,
    /// `startarrow` and `endarrow`, the heads at the start and the end of an
    /// open path, each sized by its `-width` and `-length` ([`arrowhead`]).
    pub(crate) ends: (Option<LineEnd>, Option<LineEnd>),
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
        let text_box = m
            .child("textbox")
            .and_then(|textbox| Some((textbox, raw_children(textbox, "txbxContent").next()?)));
        let kind = if xml_local_name(&elem.name) == "group" {
            let (origin, size) = m.coordinate_space();
            VmlKind::Group(emu_box(origin, size))
        } else if let Some((textbox, story)) = text_box {
            let style = Source::Element(textbox).style();
            VmlKind::TextBox {
                story,
                insets: insets(raw_attr(textbox, "inset")),
                flow: VmlFlow::of(&style),
                fit_to_text: style
                    .iter()
                    .rev()
                    .find(|(k, _)| k == "mso-fit-shape-to-text")
                    .and_then(|(_, v)| truth(v))
                    == Some(true),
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
        } else if let Some(rule) = VmlRule::read(&m) {
            VmlKind::Rule(rule)
        } else {
            VmlKind::Other
        };
        let mut style = VmlStyle::read(&m);
        let geometry = match xml_local_name(&elem.name) {
            "rect" => Some(VmlGeometry::Rect),
            "roundrect" => Some(VmlGeometry::RoundRect {
                arcsize: raw_attr(elem, "arcsize").and_then(fraction).unwrap_or(0.2),
            }),
            "oval" => Some(VmlGeometry::Oval),
            "line" => Some(line_frame(elem, &mut style)),
            "shape" if m.shape_type() == Some(STRAIGHT_CONNECTOR) => Some(VmlGeometry::Line {
                reversed: (false, false),
            }),
            "shape" if is_frame_path(&m) => Some(VmlGeometry::Rect),
            _ => None,
        };
        VmlShape {
            kind,
            style,
            geometry,
            shadow: VmlShadow::read(&m),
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
                ends: (arrowhead(&m, "start"), arrowhead(&m, "end")),
            },
        }
    }

    /// The same without what it holds, to be kept when its markup is gone.
    pub(crate) fn bare(self) -> VmlShape<'static> {
        let VmlShape { kind: _, style, geometry, fill, stroke, shadow } = self;
        VmlShape { kind: VmlKind::Other, style, geometry, fill, stroke, shadow }
    }

    /// The shape's paint in the shared shape model, on a frame `size` px:
    /// its outline ([`VmlGeometry::outline`]), or the frame's rectangle
    /// when this reader draws no path of it; its fill, which a line does not
    /// take; its line, with the heads its stroke names at the ends of a line
    /// ([`LineEnd`], Part 4 §19.1.2.21: a closed path takes none); and its
    /// shadow.
    ///
    /// Deviation, declared: a fill of any `type` (gradient, pattern, tile,
    /// picture) draws as its colour.
    pub(crate) fn paint(&self, size: (f64, f64)) -> ShapePaint {
        let (geometry, text) = self.geometry.and_then(|g| g.outline(size)).map(|Outline { paths, text }| (paths, text)).unzip();
        let line = matches!(self.geometry, Some(VmlGeometry::Line { .. }));
        let outline = self.stroke.on.then(|| ShapeOutline {
            color: self.stroke.color.clone(),
            width_px: self.stroke.width_px,
            ..ShapeOutline::default()
        });
        let ends = match (geometry.iter().flatten().find_map(|path| open_path_ends(&path.cmds)), &outline) {
            (Some((start, end)), Some(outline)) => {
                let head = |e: Option<LineEnd>, at| Some(e?.path(at, outline.width_px));
                LineEnds {
                    head: head(self.stroke.ends.0, start),
                    tail: head(self.stroke.ends.1, end),
                }
            }
            _ => LineEnds::default(),
        };
        ShapePaint {
            geometry,
            text: text.unwrap_or_default(),
            fill: (self.fill.on && !line)
                .then(|| ShapeFill::Solid(css_color(&self.fill.color, self.fill.opacity))),
            outline,
            ends,
            effects: Effects { shadow: self.shadow.as_ref().and_then(|s| s.cast(size)), layered: None },
        }
    }

    /// How the picture the shape holds is drawn, in the shared picture
    /// model: cut as its `v:imagedata` says (Part 4 §19.1.2.11: `cropleft`,
    /// `croptop`, `cropright` and `cropbottom`, each a fraction of the
    /// picture, a decimal or 16.16), washed out by its `gain`
    /// ([`washout_alpha`]), with the shape's line over its frame, all
    /// turned as the shape turns ([`VmlStyle::turn`]). `None` for a
    /// shape that holds no picture, or shows it whole and upright with no
    /// line, as Word's picture frame (`_x0000_t75`) does.
    ///
    /// Deviation, declared: the shape's fill behind the picture and its
    /// shadow are not drawn, and neither are the other colour settings of
    /// §19.1.2.11.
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
        let line_width_emu = px_to_emu(self.stroke.width_px);
        PictureStyle {
            outline: picture_outline(line, Some(line_width_emu)),
            crop: crop.kept(),
            alpha: washout_alpha(imagedata),
            transform: self.style.turn,
            ..Default::default()
        }
        .kept()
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

/// Whether the attribute `name` of a `v:imagedata` names the relationship
/// of the picture it shows (Part 4 §19.1.2.11): its `r:id` or its
/// `o:relid`. Its `id` with no prefix names the element, not a
/// relationship.
pub(crate) fn names_imagedata_rel(name: &str) -> bool {
    name.contains(':') && matches!(xml_local_name(name), "id" | "relid")
}

/// The relationship id of the picture a `v:imagedata` shows: its `r:id`,
/// else its `o:relid` ([`names_imagedata_rel`]).
pub(crate) fn imagedata_rel_id(imagedata: &RawXmlElement) -> Option<&str> {
    let named = |local: &str| {
        imagedata
            .attributes
            .iter()
            .find(|(name, _)| names_imagedata_rel(name) && xml_local_name(name) == local)
            .map(|(_, v)| v.as_str())
    };
    named("id").or_else(|| named("relid"))
}

/// The frame of the line `elem` (Part 4 §19.1.2.12), whose `from` and `to`
/// points are measured from where its style places it, a bare number px:
/// the box between them, which `style` takes, and which way across it the
/// line runs. `from` is 0,0 and `to` 10,10 unless they say otherwise.
///
/// Declared: the points are added to the style's `left` and `top`, which a
/// line seldom names, and its `width` and `height` are not read.
fn line_frame(elem: &RawXmlElement, style: &mut VmlStyle) -> VmlGeometry {
    let point = |name, default: (f64, f64)| {
        let Some(written) = raw_attr(elem, name) else {
            return default;
        };
        let mut parts = written
            .split(',')
            .map(|part| length_px(part).unwrap_or(0.0));
        (parts.next().unwrap_or(0.0), parts.next().unwrap_or(0.0))
    };
    let (from, to) = (point("from", (0.0, 0.0)), point("to", (10.0, 10.0)));
    style.offset.0 += from.0.min(to.0);
    style.offset.1 += from.1.min(to.1);
    style.size = (Some((to.0 - from.0).abs()), Some((to.1 - from.1).abs()));
    VmlGeometry::Line {
        reversed: (from.0 > to.0, from.1 > to.1),
    }
}

/// Whether the shape's path is its frame: one rectangle around its whole
/// coordinate space (Part 4 §19.1.2.19 `path`, `coordorigin`, `coordsize`,
/// each its own, else its shapetype's; the `v` of a `v:path`, §19.1.2.14,
/// before them), as Word's text box shapetype writes it,
/// `m,l,21600r21600,l21600,xe`. Only moves and lines, absolute (`m`, `l`) or
/// relative (`r`), are read, so a path with curves or formulas is not one.
fn is_frame_path(m: &Merged) -> bool {
    let Some(path) = m.setting("path", "v", Some("path")) else {
        return false;
    };
    let ((ox, oy), (cw, ch)) = m.coordinate_space();
    let Some(mut points) = straight_path(path) else {
        return false;
    };
    if points.len() == 5 && points.first() == points.last() {
        points.pop();
    }
    let corners = [(ox, oy), (ox + cw, oy), (ox + cw, oy + ch), (ox, oy + ch)];
    let Some(at) = corners.iter().position(|c| points.first() == Some(c)) else {
        return false;
    };
    let turn = |step: usize| (0..4).map(move |i| corners[(at + step * i) % 4]);
    points.len() == 4 && (turn(1).eq(points.iter().copied()) || turn(3).eq(points.iter().copied()))
}

/// The points of a VML path (Part 4 §19.1.2.14 `v`) that is one figure of
/// straight lines: a move (`m`), then lines to points (`l`) and by steps
/// (`r`), closed (`x`) or not, ended (`e`). `None` for anything else.
fn straight_path(path: &str) -> Option<Vec<(f64, f64)>> {
    let mut points: Vec<(f64, f64)> = Vec::new();
    let mut rest = path.trim();
    while let Some(command) = rest.chars().next() {
        let after = &rest[command.len_utf8()..];
        let (args, next) = after.split_at(
            after
                .find(|c: char| c.is_ascii_alphabetic())
                .unwrap_or(after.len()),
        );
        let args = args.trim();
        rest = next.trim_start();
        let nums: Vec<f64> = if args.is_empty() {
            Vec::new()
        } else {
            // A number left out between commas is 0.
            args.split(',')
                .flat_map(|part| {
                    let words: Vec<&str> = part.split_whitespace().collect();
                    if words.is_empty() {
                        vec![""]
                    } else {
                        words
                    }
                })
                .map(|n| {
                    if n.is_empty() {
                        Some(0.0)
                    } else {
                        n.parse().ok()
                    }
                })
                .collect::<Option<_>>()?
        };
        if !nums.len().is_multiple_of(2) {
            return None;
        }
        let pairs = nums.chunks(2).map(|p| (p[0], p[1]));
        match command {
            'm' if points.is_empty() && nums.len() == 2 => points.extend(pairs),
            'l' if !points.is_empty() => points.extend(pairs),
            'r' if !points.is_empty() => {
                for (dx, dy) in pairs {
                    let (x, y) = *points.last()?;
                    points.push((x + dx, y + dy));
                }
            }
            'x' | 'e' if nums.is_empty() => {}
            _ => return None,
        }
    }
    Some(points)
}

/// The head at the `side` end of the shape's line (`start` or `end`; Part 4
/// §19.1.2.21 `startarrow`, `endarrow`), sized by its `-width` (`narrow`,
/// `medium`, `wide`) and `-length` (`short`, `medium`, `long`). `None` for
/// `none`, the default, or a kind the format does not name.
fn arrowhead(m: &Merged, side: &str) -> Option<LineEnd> {
    let kind = m.setting("stroke", &format!("{side}arrow"), None)?;
    if !matches!(
        kind.trim(),
        "block" | "classic" | "diamond" | "oval" | "open"
    ) {
        return None;
    }
    let size = |key: &str, small: &str, large: &str| match m
        .setting("stroke", &format!("{side}arrow{key}"), None)
        .map(str::trim)
    {
        Some(v) if v == small => EndSize::Small,
        Some(v) if v == large => EndSize::Large,
        _ => EndSize::Medium,
    };
    Some(LineEnd {
        width: size("width", "narrow", "wide"),
        length: size("length", "short", "long"),
    })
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

/// `v:textbox@inset` (Part 4 §19.1.2.22): left, top, right and bottom,
/// separated by commas, or else by spaces. One missing or unread is its
/// default.
pub(crate) fn insets(raw: Option<&str>) -> Insets {
    let default = Insets::text_default();
    let raw = raw.unwrap_or_default();
    let values: Vec<&str> = if raw.contains(',') {
        raw.split(',').map(str::trim).collect()
    } else {
        raw.split_whitespace().collect()
    };
    let px = |at: usize, default| values.get(at).and_then(|v| length_px(v)).unwrap_or(default);
    Insets {
        left: px(0, default.left),
        top: px(1, default.top),
        right: px(2, default.right),
        bottom: px(3, default.bottom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::geom::preset_paths;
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
            assert_eq!(s.style.turn, Transform::default());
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
                s.style.turn.rot.to_degrees()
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
    fn its_paint_is_a_solid_fill_and_line_around_its_outline() {
        let shape = r##"<v:rect fillcolor="#ff9" strokecolor="black [3213]" strokeweight="2.5pt"><v:fill opacity=".5"/></v:rect>"##;
        shape_with(&[], shape, |s| {
            let paint = s.paint((40.0, 30.0));
            assert_eq!(
                paint.fill,
                Some(ShapeFill::Solid("rgba(255,255,153,0.500)".into()))
            );
            let line = paint.outline.as_ref().expect("a line");
            assert_eq!(line.color, "#000000");
            assert!(close(line.width_px, 10.0 / 3.0));
            assert_eq!(paint.geometry, preset_paths("rect", 40.0, 30.0, &[]));
        });
        shape_with(&[], r#"<v:rect filled="f" stroked="f"/>"#, |s| {
            let paint = s.paint((40.0, 30.0));
            assert_eq!((paint.fill, paint.outline), (None, None));
        });
        // A shape this reader draws no path of fills its frame's rectangle.
        shape_with(&[], r#"<v:shape path="m,l10,c5,5,5,5,,xe"/>"#, |s| {
            assert_eq!(s.paint((40.0, 30.0)).geometry, None);
        });
    }

    /// Part 4 §19.1.2.16 `rect`, §19.1.2.17 `roundrect` (`arcsize`, 0.2 by
    /// default), §19.1.2.13 `oval`, §19.1.2.12 `line`: each outline is the
    /// DrawingML preset of the same shape, so the two formats draw one path.
    #[test]
    fn each_outline_is_the_preset_path_of_its_frame() {
        let (w, h) = (120.0, 80.0);
        let path = |shape: &str| shape_with(&[], shape, |s| s.paint((w, h)).geometry);
        let adj = |a: f64| [("adj".to_owned(), a)];
        assert_eq!(path("<v:rect/>"), preset_paths("rect", w, h, &[]));
        assert_eq!(
            path("<v:roundrect/>"),
            preset_paths("roundRect", w, h, &adj(10_000.0)),
            "arcsize 0.2"
        );
        assert_eq!(
            path(r#"<v:roundrect arcsize="2637f"/>"#),
            preset_paths("roundRect", w, h, &adj(2637.0 / 65536.0 * 50_000.0)),
            "a 16.16 arcsize"
        );
        assert_eq!(path("<v:oval/>"), preset_paths("ellipse", w, h, &[]));
        assert_eq!(
            path("<v:line/>"),
            preset_paths("line", w, h, &[])
        );
        assert_eq!(
            path(r#"<v:line from="10pt,20pt" to="0,0"/>"#),
            Some(vec![ShapePath { cmds: connector_path("line", &[], (w, h), (true, true)), fill: None, stroke: true }]),
            "back across and up"
        );
        // A straight connector, by number or by Word's shapetype id.
        assert_eq!(
            path(r#"<v:shape o:spt="32"/>"#),
            preset_paths("straightConnector1", w, h, &[])
        );
        assert_eq!(
            path(r##"<v:shape type="#_x0000_t32"/>"##),
            preset_paths("straightConnector1", w, h, &[])
        );
    }

    /// Part 4 §19.1.2.19 `path`, `coordsize`, `coordorigin`: a shape whose
    /// path is one rectangle around its coordinate space is drawn as its
    /// frame, in either direction, from any corner, closed or not.
    #[test]
    fn a_shape_whose_path_is_its_frame_draws_a_rectangle() {
        let rect = |types: &[&str], shape: &str| {
            shape_with(types, shape, |s| s.geometry == Some(VmlGeometry::Rect))
        };
        let text_box_type = r#"<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"/>"#;
        assert!(
            rect(&[text_box_type], r##"<v:shape type="#_x0000_t202"/>"##),
            "Word's text box type"
        );
        assert!(
            rect(&[], r#"<v:shape path="m0,0l1000,0,1000,1000,0,1000xe"/>"#),
            "the default coordinate space"
        );
        assert!(rect(
            &[],
            r#"<v:shape coordorigin="-50,10" coordsize="100,20" path="m50,30l-50,30,-50,10,50,10e"/>"#
        ));
        assert!(
            rect(
                &[],
                r#"<v:shape coordsize="10,10"><v:path v="m,l10,,10,10,,10x"/></v:shape>"#
            ),
            "a v:path's v"
        );
        // Anything else is a path this reader does not draw.
        assert!(
            !rect(&[], r#"<v:shape path="m0,0l1000,0,500,1000xe"/>"#),
            "a triangle"
        );
        assert!(
            !rect(&[], r#"<v:shape path="m0,0l500,0,500,500,0,500xe"/>"#),
            "a quarter of the space"
        );
        assert!(
            !rect(&[], r#"<v:shape path="m0,0c1000,0,1000,1000,0,1000xe"/>"#),
            "a curve"
        );
        assert!(
            !rect(&[], r#"<v:shape path="m@4@5l@4@11@9@11@9@5xe"/>"#),
            "formulas"
        );
        assert!(!rect(&[], r#"<v:shape/>"#), "no path");
        // Word's picture frame type, with no picture, draws nothing.
        assert_eq!(
            shape_with(
                &[],
                r##"<v:shape type="#_x0000_t75" style="width:10pt;height:10pt"/>"##,
                |s| s.geometry
            ),
            None
        );
    }

    /// Part 4 §19.1.2.12: a line's frame spans its `from` and `to` points,
    /// a bare number px, 0,0 and 10,10 by default.
    #[test]
    fn a_line_spans_its_from_and_to_points() {
        let pt = pt_to_px;
        shape_with(
            &[],
            r#"<v:line style="position:absolute" from="75pt,49pt" to="168pt,9pt"/>"#,
            |s| {
                assert!(
                    close(s.style.offset.0, pt(75.0)) && close(s.style.offset.1, pt(9.0)),
                    "{:?}",
                    s.style.offset
                );
                let (w, h) = (s.style.size.0.unwrap(), s.style.size.1.unwrap());
                assert!(close(w, pt(93.0)) && close(h, pt(40.0)), "{w} by {h}");
                assert_eq!(
                    s.geometry,
                    Some(VmlGeometry::Line {
                        reversed: (false, true)
                    })
                );
            },
        );
        shape_with(&[], "<v:line/>", |s| {
            assert_eq!(
                (s.style.offset, s.style.size),
                ((0.0, 0.0), (Some(10.0), Some(10.0)))
            );
        });
    }

    /// Part 4 §19.1.2.19 `flip` and `rotation`: the shape is mirrored, then
    /// turned clockwise about its frame's centre. Mirrored both ways and
    /// turned 70 degrees, a corner lands where a 250 degree turn puts it.
    #[test]
    fn a_shape_turns_and_mirrors_as_its_style_says() {
        let frame = (10.0, 20.0, 100.0, 50.0);
        let turn = shape_with(
            &[],
            r#"<v:rect style="width:75pt;height:37.5pt;rotation:70;flip:x y"/>"#,
            |s| s.style.turn,
        );
        assert_eq!(
            turn,
            Transform {
                rot: 70f64.to_radians(),
                flip_h: true,
                flip_v: true
            }
        );
        let (cx, cy) = (60.0, 45.0);
        let (sin, cos) = 250f64.to_radians().sin_cos();
        let (dx, dy) = (10.0 - cx, 20.0 - cy);
        let (x, y) = turn.map(frame, (10.0, 20.0));
        assert!(
            close(x, cx + dx * cos - dy * sin) && close(y, cy + dx * sin + dy * cos),
            "({x}, {y})"
        );
        for (flip, want) in [
            ("x", (true, false)),
            ("y", (false, true)),
            ("xy", (true, true)),
            ("yx", (true, true)),
        ] {
            let turn = shape_with(&[], &format!(r#"<v:rect style="flip:{flip}"/>"#), |s| s.style.turn);
            assert_eq!((turn.flip_h, turn.flip_v), want, "{flip}");
        }
    }

    /// Part 4 §19.1.2.18: a shadow is grey, 2 pt across and 2 pt down, and
    /// opaque unless it says otherwise; an offset can be a share of the
    /// shape's size. One that is not turned on casts none (declared, against
    /// Part 4's default).
    #[test]
    fn a_shadow_falls_two_points_across_and_down_in_grey() {
        let shadow = |shape: &str| shape_with(&[], shape, |s| s.paint((100.0, 40.0)).effects.shadow);
        let two_pt = pt_to_px(2.0);
        assert_eq!(
            shadow(r#"<v:rect><v:shadow on="t"/></v:rect>"#),
            Some(OuterShadow {
                color: "#808080".into(),
                dx: two_pt,
                dy: two_pt,
                blur: 0.0
            })
        );
        assert_eq!(
            shadow(
                r##"<v:rect><v:shadow on="t" color="#622423 [1605]" opacity=".5" offset=",3pt"/></v:rect>"##
            ),
            Some(OuterShadow {
                color: "rgba(98,36,35,0.500)".into(),
                dx: two_pt,
                dy: pt_to_px(3.0),
                blur: 0.0
            }),
            "a part left out keeps its default"
        );
        assert_eq!(
            shadow(r#"<v:rect><v:shadow on="t" offset="10%,-25%"/></v:rect>"#),
            Some(OuterShadow {
                color: "#808080".into(),
                dx: 10.0,
                dy: -10.0,
                blur: 0.0
            }),
            "a share of the shape's size"
        );
        assert_eq!(
            shadow(r##"<v:rect><v:shadow color="#868686"/></v:rect>"##),
            None,
            "not turned on"
        );
        assert_eq!(shadow(r#"<v:rect><v:shadow on="f"/></v:rect>"#), None);
        assert_eq!(
            shadow(r#"<v:rect><v:shadow on="t" offset="0,0"/></v:rect>"#),
            None,
            "under the shape"
        );
        assert_eq!(shadow("<v:rect/>"), None);
    }

    /// Part 4 §19.1.2.21: a line's stroke names the heads at its ends, each
    /// as wide and as long as its `-width` and `-length` say, medium unless
    /// they do; the heads are the size of DrawingML's of the same size. A
    /// closed path takes none.
    #[test]
    fn a_line_takes_the_heads_its_stroke_names() {
        let heads = |shape: &str| shape_with(&[], shape, |s| s.paint((100.0, 0.0)).ends);
        let line = |stroke: &str| {
            format!(
                r#"<v:line from="0,0" to="100,0" strokeweight="3pt"><v:stroke {stroke}/></v:line>"#
            )
        };
        let path = connector_path("line", &[], (100.0, 0.0), (false, false));
        let (start, end) = open_path_ends(&path).expect("an open line");
        let head = |width, length, at| Some(LineEnd { width, length }.path(at, pt_to_px(3.0)));
        assert_eq!(
            heads(&line(r#"endarrow="block""#)),
            LineEnds {
                head: None,
                tail: head(EndSize::Medium, EndSize::Medium, end)
            }
        );
        assert_eq!(
            heads(&line(
                r#"startarrow="oval" startarrowwidth="narrow" startarrowlength="long""#
            )),
            LineEnds {
                head: head(EndSize::Small, EndSize::Large, start),
                tail: None
            }
        );
        assert_eq!(heads(&line(r#"endarrow="none""#)), LineEnds::default());
        assert_eq!(heads(&line("")), LineEnds::default());
        assert_eq!(
            shape_with(
                &[],
                r#"<v:rect><v:stroke endarrow="block"/></v:rect>"#,
                |s| s.paint((10.0, 10.0)).ends
            ),
            LineEnds::default(),
            "a closed path"
        );
        let filled = shape_with(&[], &line(""), |s| s.paint((100.0, 0.0)).fill);
        assert_eq!(filled, None, "a line takes no fill");
    }

    #[test]
    fn a_shape_is_what_it_holds() {
        let typed = |types: &[&str], shape: &str| {
            shape_with(types, shape, |s| match s.kind {
                VmlKind::TextBox { .. } => "text box",
                VmlKind::TextPath(_) => "text path",
                VmlKind::Picture(_) => "picture",
                VmlKind::Rule(_) => "rule",
                VmlKind::Group(_) => "group",
                VmlKind::Other => "other",
            })
        };
        let kind = |inner: &str| typed(&[], &format!("<v:shape>{inner}</v:shape>"));
        assert_eq!(kind("<v:textbox><w:txbxContent/></v:textbox>"), "text box");
        // Part 4 §14.9.1: its story makes a text box, not the element alone.
        assert_eq!(kind("<v:textbox/>"), "other", "no story");
        assert_eq!(kind(r#"<v:textbox/><v:imagedata r:id="rId1"/>"#), "picture", "no story");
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
        assert_eq!(typed(&[], "<v:group><v:rect/></v:group>"), "group");
        assert_eq!(kind("<v:stroke/>"), "other");
        assert_eq!(typed(&[], r#"<v:rect o:hr="t"/>"#), "rule");
        assert_eq!(typed(&[], r#"<v:rect o:hr="f"/>"#), "other");
    }

    /// Part 4 §19.1.2.16 `o:hr`, `o:hrpct` and `o:hralign` (ST_HrAlign,
    /// §19.2.3.16): a horizontal rule spans its share of the line, in tenths
    /// of a percent (MS-ODRAW §2.3.4.23), all of it when it names none, 0 or
    /// more than all, and stands at the left unless it says otherwise.
    #[test]
    fn a_rule_spans_its_share_of_the_line_where_its_alignment_puts_it() {
        let rule = |attrs: &str| {
            shape_with(&[], &format!(r#"<v:rect o:hr="t" {attrs}/>"#), |s| match s.kind {
                VmlKind::Rule(rule) => rule,
                _ => panic!("{attrs}: not a rule"),
            })
        };
        let at = |share, lead| VmlRule { share, lead };
        assert_eq!(rule(r#"o:hrstd="t" o:hralign="center" o:hrpct="0""#), at(1.0, 0.5));
        assert_eq!(rule(""), at(1.0, 0.0), "the defaults");
        assert_eq!(rule(r#"o:hrpct="500" o:hralign="right""#), at(0.5, 1.0));
        assert_eq!(rule(r#"o:hrpct="250""#), at(0.25, 0.0), "tenths of a percent");
        assert_eq!(rule(r#"o:hrpct="2500""#), at(1.0, 0.0), "no wider than the line");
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
            shape_with(&[], r#"<v:shape><v:textbox><w:txbxContent/></v:textbox></v:shape>"#, |s| s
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
                &format!("<v:shape><v:textbox{attr}><w:txbxContent/></v:textbox></v:shape>"),
                |s| match s.kind {
                    VmlKind::TextBox { insets: Insets { left, top, right, bottom }, .. } => [left, top, right, bottom],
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

    /// `mso-fit-shape-to-text` in the `v:textbox`'s own style (§19.1.2.22):
    /// false unless it says true, its last declaration counting.
    #[test]
    fn a_text_box_fits_its_text_only_when_its_style_says_so() {
        let fits = |attr: &str| {
            shape_with(
                &[],
                &format!(r#"<v:shape style="mso-fit-shape-to-text:t"><v:textbox{attr}><w:txbxContent/></v:textbox></v:shape>"#),
                |s| match s.kind {
                    VmlKind::TextBox { fit_to_text, .. } => fit_to_text,
                    _ => panic!("a text box"),
                },
            )
        };
        assert!(!fits(""), "the shape's own style is not the text box's");
        assert!(fits(r#" style="mso-fit-shape-to-text:t""#));
        assert!(fits(r#" style="mso-next-textbox:#_x0000_s1; mso-fit-shape-to-text : true""#));
        assert!(!fits(r#" style="mso-fit-shape-to-text:f""#));
        assert!(!fits(r#" style="mso-fit-shape-to-text:t;mso-fit-shape-to-text:f""#));
    }

    /// `mso-width-percent` and `mso-height-percent` are tenths of a percent
    /// of the box their `-relative` names, which the reader defaults; 0, a
    /// percent past 1000 % and one that is no number are none.
    #[test]
    fn a_shape_reads_its_relative_size_in_tenths_of_a_percent() {
        let read = |style: &str| {
            shape_with(&[], &format!(r#"<v:shape style="{style}"/>"#), |s| {
                s.style.relative_size
            })
        };
        let (width, height) =
            read("mso-width-percent:400;mso-width-relative:margin;mso-height-percent:1000");
        assert_eq!(
            width,
            Some(VmlShare {
                fraction: 0.4,
                base: Some(VmlHBase::Margin)
            })
        );
        assert_eq!(
            height,
            Some(VmlShare {
                fraction: 1.0,
                base: None
            })
        );
        let (_, height) = read("mso-height-percent:900;mso-height-relative:bottom-margin-area");
        assert_eq!(
            height,
            Some(VmlShare {
                fraction: 0.9,
                base: Some(VmlVBase::BottomMarginArea)
            })
        );
        assert_eq!(
            read("mso-width-percent:0;mso-height-percent:10001"),
            (None, None)
        );
        assert_eq!(read("mso-width-percent:wide"), (None, None));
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
