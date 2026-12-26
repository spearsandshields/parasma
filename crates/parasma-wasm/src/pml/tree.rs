//! What a slide, a layout, a master or a diagram draws (`p:spTree`, §19.3.1.45).
//!
//! Each object is read by itself, from markup that is kept raw only as long as that takes.
//! What does not parse of it is left out, and the rest of the slide is still there.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ooxml_dml::types::{
    BlipFillProperties, CTStyleMatrixReference, CTTable, CTTextBodyProperties, CTTextListStyle, EGFillProperties, ShapeStyle, TextParagraph,
};
use ooxml_opc::Relationships;
use ooxml_xml::RawXmlElement;
use quick_xml::events::Event;

use super::links::SlideLinks;
use super::shape::{chart_key, image_key};
use crate::engine::images::{is_metafile, ImageBytes, MediaParts, PartBytes};
use crate::engine::opc::{resolve_target, OpcPackage};
use crate::engine::raw_shape::{child_space, fill_of, group_fill, key_picture, member_click, shape_props, space_in, xfrm_of};
use crate::engine::raw_xml::{child, elements, raw_attr, raw_children, understood, xml_local_name};
use crate::engine::shape::{GroupFill, ShapeProps};
use crate::engine::text_body::settle_links;
use crate::engine::transform::{EmuBox, GroupTransform, Transform};
use crate::engine::typed_xml::{parse_as, xml_reader};

/// The relationship from a slide to the drawing that a program has written for a diagram, so
/// that a reader need not lay the diagram out (MS-ODRAWXML).
const REL_DIAGRAM_DRAWING: &str = "http://schemas.microsoft.com/office/2007/relationships/diagramDrawing";

/// The most objects that a deck draws, those in groups and diagrams and the placeholders of
/// its layouts and masters among them. Declared: those after them are left out.
pub(super) const MAX_OBJECTS: usize = 200_000;

/// The most bytes that are read of parts which were read before. A program names a slide or
/// the drawing of a diagram once, but the names of one that is named thousands of times take
/// a hundred bytes each. Declared: past them such a slide is blank and such a diagram empty.
pub(super) const MAX_REPEATED_BYTES: usize = 8 * 1024 * 1024;

/// Which placeholder a shape is, for its slide, layout and master to find each other's
/// (`p:ph`, §19.3.1.36).
#[derive(Debug, Clone)]
pub(crate) struct Ph {
    kind: Option<String>,
    /// 0 for one that has none.
    pub(crate) idx: u32,
}

impl Ph {
    /// `ph@type`: one that has none is for an object of any kind.
    pub(crate) fn kind(&self) -> &str {
        self.kind.as_deref().unwrap_or("obj")
    }
}

/// The text of a shape (`p:txBody`, §19.3.1.51).
#[derive(Debug, Clone)]
pub(crate) struct Body {
    pub(crate) pr: CTTextBodyProperties,
    pub(crate) list: Option<CTTextListStyle>,
    pub(crate) p: Vec<TextParagraph>,
}

/// A shape (`p:sp`, §19.3.1.43) or a line between shapes (`p:cxnSp`, §19.3.1.19).
#[derive(Debug, Clone)]
pub(crate) struct Sp {
    pub(crate) ph: Option<Ph>,
    /// Its own box, `None` for a placeholder that takes that of its layout.
    pub(crate) own: Option<EmuBox>,
    pub(crate) props: ShapeProps,
    pub(crate) style: Option<ShapeStyle>,
    pub(crate) body: Option<Body>,
    /// Where a click on it goes ([`super::links`]).
    pub(crate) link: Option<Rc<str>>,
}

/// A picture (`p:pic`, §19.3.1.37).
#[derive(Debug, Clone)]
pub(crate) struct Pic {
    pub(crate) key: String,
    pub(crate) ph: Option<Ph>,
    /// Its own box, `None` for one in a placeholder that takes that of its layout.
    pub(crate) own: Option<EmuBox>,
    pub(crate) fill: BlipFillProperties,
    pub(crate) props: ShapeProps,
    pub(crate) link: Option<Rc<str>>,
}

#[derive(Debug, Clone)]
pub(crate) enum What {
    Shape(Box<Sp>),
    Line(Box<Sp>),
    Picture(Box<Pic>),
    /// A table (§21.1.3.13) in a frame.
    Table(Box<CTTable>, EmuBox),
    /// The chart with this key (§21.2) in a frame that turns.
    Chart(String, EmuBox, Transform),
}

/// What holds an object, in the order in which they are drawn.
///
/// Declared: a slide lays its objects over each other in the order of the file, and here
/// those of a group or a diagram lie over all that the slide holds itself. The pictures,
/// lines and tables in a group are not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Holder {
    Slide,
    Group,
    Diagram,
}

/// An object, and where its groups put it.
#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub(crate) holder: Holder,
    pub(crate) group: GroupTransform,
    pub(crate) what: What,
}

/// The background of a slide, a layout or a master (`p:bg`, §19.3.1.1).
pub(super) enum Bg {
    /// The fill in `p:bgPr` (§19.3.1.2).
    Own(EGFillProperties),
    /// The fill of the theme that `p:bgRef` names, and its colour (§19.3.1.3).
    Style(CTStyleMatrixReference),
}

/// What a slide, a layout or a master has besides its objects.
#[derive(Default)]
pub(super) struct Part {
    pub(super) bg: Option<Bg>,
    /// `p:clrMap` (§19.3.1.6) of a master.
    pub(super) clr_map: Option<RawXmlElement>,
    /// `p:clrMapOvr` (§19.3.1.7) of a layout or a slide.
    pub(super) clr_map_ovr: Option<RawXmlElement>,
    /// `p:txStyles` (§19.3.1.52) of a master.
    pub(super) tx_styles: Option<RawXmlElement>,
    pub(super) items: Vec<Item>,
}

/// The package of a deck, and what was found in it so far.
pub(super) struct Files<'a> {
    pub(super) pkg: OpcPackage<'a>,
    pub(super) images: Vec<(String, ImageBytes)>,
    pub(super) charts: Vec<(String, PartBytes)>,
    /// Which slide each slide part is, from 0, and the first one that it is if it is several.
    pub(super) slides: HashMap<String, usize>,
    /// How many slides there are.
    pub(super) count: usize,
    media: MediaParts,
    /// The keys of `images` and `charts`.
    keys: HashSet<String>,
    /// How many objects more the deck can have.
    left: usize,
    /// How long each part is that was read, and how many bytes were read again.
    sizes: HashMap<String, usize>,
    repeated: usize,
}

impl<'a> Files<'a> {
    pub(super) fn new(pkg: OpcPackage<'a>) -> Self {
        Files {
            pkg,
            images: Vec::new(),
            charts: Vec::new(),
            slides: HashMap::new(),
            count: 0,
            media: MediaParts::default(),
            keys: HashSet::new(),
            left: MAX_OBJECTS,
            sizes: HashMap::new(),
            repeated: 0,
        }
    }

    /// The part `path`, `None` also past [`MAX_REPEATED_BYTES`].
    pub(super) fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        if let Some(size) = self.sizes.get(path) {
            self.repeated += size;
            if self.repeated > MAX_REPEATED_BYTES {
                return None;
            }
        }
        let bytes = self.pkg.read_part(path)?;
        self.sizes.insert(path.to_string(), bytes.len());
        Some(bytes)
    }
}

/// Reads the objects of one part of the package.
pub(super) struct Reader<'a, 'b> {
    files: &'a mut Files<'b>,
    path: &'a str,
    rels: Rc<Relationships>,
    /// The slide that it is or is on, from 0. A layout and a master are on none.
    slide: Option<usize>,
    /// What tells the keys of its pictures from those of other parts, as the ids of
    /// relationships begin anew in each: the number of the slide, or the path of a diagram.
    keys: String,
    items: Vec<Item>,
}

/// What an object takes from the groups that it is in.
struct Held {
    holder: Holder,
    group: GroupTransform,
    fill: Option<Rc<GroupFill>>,
}

impl<'b> Reader<'_, 'b> {
    pub(super) fn of<'a>(files: &'a mut Files<'b>, path: &'a str, slide: Option<usize>) -> Reader<'a, 'b> {
        let keys = slide.map_or_else(|| path.to_string(), |slide| slide.to_string());
        Reader { rels: files.pkg.rels(path), files, path, slide, keys, items: Vec::new() }
    }

    /// The slide, the layout or the master `xml`, `None` if it cannot be read as one.
    pub(super) fn part(mut self, xml: &[u8]) -> Option<Part> {
        let mut part = Part::default();
        let on_slide = Held { holder: Holder::Slide, group: GroupTransform::IDENTITY, fill: None };
        each_element(xml, &["sld", "sldLayout", "sldMaster"], &["cSld", "spTree"], &mut |element| match xml_local_name(&element.name) {
            "bg" => part.bg = self.background(&element),
            "clrMap" => part.clr_map = Some(element),
            "clrMapOvr" => part.clr_map_ovr = Some(element),
            "txStyles" => part.tx_styles = Some(element),
            // Declared: of what a layout or a master draws, only the placeholders are read,
            // for the slides to take their places and list styles.
            _ if self.slide.is_none() && placeholder(&element).is_none() => {}
            _ => self.object(&element, &on_slide),
        })?;
        self.items.sort_by_key(|item| item.holder);
        part.items = self.items;
        Some(part)
    }

    fn background(&mut self, element: &RawXmlElement) -> Option<Bg> {
        if let Some(style) = child(element, "bgRef") {
            return parse_as(style).map(Bg::Style);
        }
        let mut fill = parse_as(fill_of(child(element, "bgPr")?)?)?;
        key_picture(Some(&mut fill), &mut |id| self.fill_picture(id));
        Some(Bg::Own(fill))
    }

    /// The key of the picture `id`, whose bytes are kept. One without a file draws nothing.
    fn picture(&mut self, id: &str) -> String {
        let key = image_key(&self.keys, id);
        let Files { pkg, media, images, keys, .. } = &mut *self.files;
        if let Some(rel) = self.rels.get(id).filter(|_| keys.insert(key.clone())) {
            let part = resolve_target(self.path, &rel.target);
            images.extend(media.picture(&part, &key, &mut || pkg.read_part(&part)).map(|picture| (key.clone(), picture)));
        }
        key
    }

    /// The same for a picture that fills. Declared: a metafile fills nothing, as the paint
    /// of a fill has no more than its placeholder for it, which would hide the text that is
    /// under the shape.
    pub(super) fn fill_picture(&mut self, id: &str) -> Option<String> {
        let part = resolve_target(self.path, &self.rels.get(id)?.target);
        (!is_metafile(&part)).then(|| self.picture(id))
    }

    /// The key of the chart `id`, whose part is kept.
    fn chart(&mut self, id: &str) -> Option<String> {
        let rel = self.rels.get(id)?;
        let key = chart_key(self.slide?, id);
        let Files { pkg, media, charts, keys, .. } = &mut *self.files;
        if keys.insert(key.clone()) {
            let part = resolve_target(self.path, &rel.target);
            charts.extend(media.part(&part, &key, &mut || pkg.read_part(&part)).map(|chart| (key.clone(), chart)));
        }
        Some(key)
    }

    fn links(&self) -> SlideLinks<'_> {
        SlideLinks { rels: &self.rels, part: self.path, slides: &self.files.slides, count: self.files.count, place: self.slide.unwrap_or(0) }
    }

    fn object(&mut self, element: &RawXmlElement, held: &Held) {
        let mut found = Vec::new();
        understood(element, &mut found);
        for element in found {
            let name = xml_local_name(&element.name);
            let is_read = match name {
                "sp" | "graphicFrame" | "grpSp" => true,
                "cxnSp" | "pic" => held.holder == Holder::Slide,
                _ => false,
            };
            if !is_read || self.files.left == 0 {
                continue;
            }
            self.files.left -= 1;
            let what = match name {
                "grpSp" => {
                    self.group(element, held);
                    continue;
                }
                "graphicFrame" => {
                    self.frame(element, held);
                    continue;
                }
                "pic" => self.pic(element).map(|pic| What::Picture(Box::new(pic))),
                "cxnSp" => Some(What::Line(Box::new(self.shape(element, held)))),
                _ => Some(What::Shape(Box::new(self.shape(element, held)))),
            };
            self.items.extend(what.map(|what| Item { holder: held.holder, group: held.group, what }));
        }
    }

    /// The members of a group (`p:grpSp`, §19.3.1.22). One without a box holds them as what
    /// it is in would.
    fn group(&mut self, element: &RawXmlElement, held: &Held) {
        let props = child(element, "grpSpPr");
        let inner = props.and_then(xfrm_of).and_then(|(own, turn)| held.group.inside(own, child_space(props, own), turn));
        let inside = Held {
            holder: held.holder.max(Holder::Group),
            group: inner.unwrap_or(held.group),
            fill: group_fill(props, held.fill.as_ref(), &mut |id| self.fill_picture(id)),
        };
        elements(element).for_each(|member| self.object(member, &inside));
    }

    fn shape(&mut self, element: &RawXmlElement, held: &Held) -> Sp {
        let sp_pr = child(element, "spPr");
        let mut props = sp_pr.and_then(|sp_pr| shape_props(sp_pr, held.fill.as_ref())).unwrap_or_default();
        // Nothing draws the picture of a placeholder on a layout.
        let is_drawn = self.slide.is_some();
        key_picture(props.typed.fill_properties.as_deref_mut(), &mut |id| if is_drawn { self.fill_picture(id) } else { None });
        Sp {
            ph: placeholder(element),
            own: sp_pr.and_then(xfrm_of).map(|(own, _)| own),
            props,
            style: child(element, "style").and_then(parse_as),
            body: child(element, "txBody").map(|body| self.body(body)),
            link: self.click(element),
        }
    }

    fn click(&self, element: &RawXmlElement) -> Option<Rc<str>> {
        self.links().of(&parse_as(member_click(element)?)?)
    }

    fn body(&self, element: &RawXmlElement) -> Body {
        let mut p: Vec<TextParagraph> = raw_children(element, "p").filter_map(parse_as).collect();
        settle_links(&mut p, &|click| self.links().of(click));
        Body { pr: child(element, "bodyPr").and_then(parse_as).unwrap_or_default(), list: child(element, "lstStyle").and_then(parse_as), p }
    }

    /// `None` for a picture without the name of a file.
    fn pic(&mut self, element: &RawXmlElement) -> Option<Pic> {
        let sp_pr = child(element, "spPr")?;
        let fill: BlipFillProperties = parse_as(child(element, "blipFill")?)?;
        Some(Pic {
            key: self.picture(fill.blip.as_deref()?.embed.as_deref()?),
            ph: placeholder(element),
            own: xfrm_of(sp_pr).map(|(own, _)| own),
            fill,
            props: shape_props(sp_pr, None).unwrap_or_default(),
            link: self.click(element),
        })
    }

    /// What a graphic frame holds (`p:graphicFrame`, §19.3.1.21): a table, a chart or a
    /// diagram.
    fn frame(&mut self, element: &RawXmlElement, held: &Held) {
        let nowhere = EmuBox { off_x: 0, off_y: 0, ext_cx: 0, ext_cy: 0 };
        let (at, turn) = xfrm_of(element).unwrap_or((nowhere, Transform::default()));
        let data = child(element, "graphic").and_then(|graphic| child(graphic, "graphicData"));
        for inner in data.into_iter().flat_map(elements) {
            let what = match xml_local_name(&inner.name) {
                "tbl" if held.holder == Holder::Slide => self.table(inner).map(|table| What::Table(Box::new(table), at)),
                "chart" => raw_attr(inner, "id").and_then(|id| self.chart(id)).map(|key| What::Chart(key, at, turn)),
                "relIds" => {
                    self.diagram(inner, at, &held.group);
                    None
                }
                _ => None,
            };
            self.items.extend(what.map(|what| Item { holder: held.holder, group: held.group, what }));
        }
    }

    fn table(&self, element: &RawXmlElement) -> Option<CTTable> {
        let mut table: CTTable = parse_as(element)?;
        for text in table.tr.iter_mut().flat_map(|row| &mut row.tc).filter_map(|cell| cell.tx_body.as_mut()) {
            settle_links(&mut text.p, &|click| self.links().of(click));
        }
        Some(table)
    }

    /// The shapes of a diagram whose parts `rel_ids` names (`dgm:relIds`, §21.4.2.22), laid
    /// over its frame `at`. They are those that the program which saved the deck has drawn
    /// (`dsp:drawing`, MS-ODRAWXML). Declared: a diagram without such a drawing is not
    /// laid out, so it is empty, and groups in the drawing are not read, nor the boxes that
    /// some of its texts have for themselves (`dsp:txXfrm`).
    fn diagram(&mut self, rel_ids: &RawXmlElement, at: EmuBox, group: &GroupTransform) -> Option<()> {
        let data = resolve_target(self.path, &self.rels.get(raw_attr(rel_ids, "dm")?)?.target);
        // The drawing is a relationship of the slide, which the data name.
        let rel = self.rels.get(&drawing_id(&self.files.read(&data)?)?).filter(|rel| rel.relationship_type == REL_DIAGRAM_DRAWING)?;
        let path = resolve_target(self.path, &rel.target);
        let xml = self.files.read(&path)?;

        let mut shapes = Vec::new();
        each_element(&xml, &["drawing"], &["spTree"], &mut |element| {
            shapes.extend(Some(element).filter(|element| xml_local_name(&element.name) == "sp"));
        })?;
        // The drawing says nothing of its space: it is what the shapes take of it.
        let boxes = shapes.iter().filter_map(|shape| Some(xfrm_of(child(shape, "spPr")?)?.0));
        let sides = boxes.map(|b| (b.off_x, b.off_y, b.off_x.saturating_add(b.ext_cx), b.off_y.saturating_add(b.ext_cy)));
        let (x0, y0, x1, y1) = sides.reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))?;
        let space = EmuBox { off_x: x0, off_y: y0, ext_cx: x1.saturating_sub(x0), ext_cy: y1.saturating_sub(y0) };
        let group = group.inside(at, space_in(space, at), Transform::default())?;

        // Its pictures and links are those of its own relationships.
        let mut reader = Reader { keys: path.clone(), ..Reader::of(self.files, &path, self.slide) };
        let held = Held { holder: Holder::Diagram, group, fill: None };
        shapes.iter().for_each(|shape| reader.object(shape, &held));
        let items = reader.items;
        self.items.extend(items);
        Some(())
    }
}

/// The relationship of the slide to the drawing of a diagram, which the extension
/// `dsp:dataModelExt` (MS-ODRAWXML) of its data names.
fn drawing_id(data: &[u8]) -> Option<String> {
    let (mut reader, mut buf) = (xml_reader(data), Vec::new());
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"dataModelExt" => {
                return raw_attr(&RawXmlElement::from_empty(&e), "relId").map(str::to_owned);
            }
            Event::Eof => return None,
            _ => buf.clear(),
        }
    }
}

/// Which placeholder an object is (`p:nvPr/p:ph`).
fn placeholder(element: &RawXmlElement) -> Option<Ph> {
    let nv = elements(element).find(|e| xml_local_name(&e.name).starts_with("nv"))?;
    let ph = child(child(nv, "nvPr")?, "ph")?;
    Some(Ph { kind: raw_attr(ph, "type").map(str::to_owned), idx: raw_attr(ph, "idx").and_then(|idx| idx.trim().parse().ok()).unwrap_or(0) })
}

/// Hands `each` the elements in the root of `xml` one after the other, whole, and in the
/// place of one that `open` names those in it. Gives the root with its attributes, and nothing
/// in it, or `None` if it is none of `roots`, or the markup is broken.
pub(super) fn each_element(xml: &[u8], roots: &[&str], open: &[&str], each: &mut dyn FnMut(RawXmlElement)) -> Option<RawXmlElement> {
    let (mut reader, mut buf) = (xml_reader(xml), Vec::new());
    let (mut depth, mut root) = (0, None);
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(e) => {
                let name = e.local_name();
                let name = std::str::from_utf8(name.as_ref()).ok()?;
                if depth == 0 && !roots.contains(&name) {
                    return None;
                }
                if depth == 0 {
                    root = Some(RawXmlElement::from_empty(&e));
                }
                if depth == 0 || open.contains(&name) {
                    depth += 1;
                } else {
                    each(RawXmlElement::from_reader(&mut reader, &e).ok()?);
                }
            }
            Event::Empty(e) if depth > 0 => each(RawXmlElement::from_empty(&e)),
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    return root;
                }
            }
            Event::Eof => return None,
            _ => {}
        }
        buf.clear();
    }
}
