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

use super::inherit::MAX_PLACEHOLDERS;
use super::links::SlideLinks;
use super::shape::{chart_key, image_key};
use crate::engine::images::{ImageBytes, MediaParts, PartBytes};
use crate::engine::opc::{resolve_part_path, OpcPackage};
use crate::engine::raw_shape::{
    box_and_turn, child_space, fill_of, group_fill, key_picture, member_click, member_is_hidden, shape_props, space_in, xfrm_of,
};
use crate::engine::raw_xml::{child, elements, raw_attr, raw_children, understood, xml_local_name};
use crate::engine::shape::{GroupFill, ShapeProps};
use crate::engine::text_body::{keep_letters, settle_links};
use crate::engine::transform::{EmuBox, GroupTransform, Transform};
use crate::engine::typed_xml::{parse_as, xml_reader};

/// The relationship from a slide to the drawing that a program has written for a diagram, so
/// that a reader need not lay the diagram out (MS-ODRAWXML).
const REL_DIAGRAM_DRAWING: &str = "http://schemas.microsoft.com/office/2007/relationships/diagramDrawing";

/// The most objects that a deck has, those in groups and diagrams, those of its layouts and
/// masters and the cells of its tables among them. Declared: those after them are left out.
pub(super) const MAX_OBJECTS: usize = 200_000;

/// The most letters in the texts of a slide, a layout or a master, those of its tables and
/// diagrams among them. All of them are laid out before it shows, and this many take half a
/// second. A slide full of text has 2,000. Declared: those after them are left out.
pub(super) const MAX_LETTERS: usize = 1 << 18;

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
    /// The box that a shape of a diagram has for its text, and how that turns in it
    /// (`dsp:txXfrm`, MS-ODRAWXML).
    pub(crate) text_box: Option<(EmuBox, Transform)>,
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

/// An object, and where its groups put it.
#[derive(Debug, Clone)]
pub(crate) struct Item {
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
    /// `@showMasterSp` of a layout (§19.3.1.39) or a slide (§19.3.1.38), if it is off.
    pub(super) hides_master: bool,
    /// `@show` of a slide, the same.
    pub(super) is_hidden: bool,
    /// The placeholders of a layout or a master, which draw nothing. The slides take their
    /// places and styles.
    pub(super) places: Vec<Sp>,
    /// Its other objects, each over those before it, as the file has them (§19.3.1.45).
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

    /// Whether the deck can have one object more, which it has then.
    fn takes_one(&mut self) -> bool {
        let has_room = self.left > 0;
        self.left -= usize::from(has_room);
        has_room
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
    /// How many letters more its texts can have.
    letters: usize,
    places: Vec<Sp>,
    items: Vec<Item>,
}

/// What an object takes from the groups that it is in.
struct Held {
    group: GroupTransform,
    fill: Option<Rc<GroupFill>>,
}

impl<'b> Reader<'_, 'b> {
    pub(super) fn of<'a>(files: &'a mut Files<'b>, path: &'a str, slide: Option<usize>) -> Reader<'a, 'b> {
        let keys = slide.map_or_else(|| path.to_string(), |slide| slide.to_string());
        Reader { rels: files.pkg.rels(path), files, path, slide, keys, letters: MAX_LETTERS, places: Vec::new(), items: Vec::new() }
    }

    /// The slide, the layout or the master `xml`, `None` if it cannot be read as one.
    pub(super) fn part(mut self, xml: &[u8]) -> Option<Part> {
        let mut part = Part::default();
        let on_slide = Held { group: GroupTransform::IDENTITY, fill: None };
        let root = each_element(xml, &["sld", "sldLayout", "sldMaster"], &["cSld", "spTree"], &mut |element| match xml_local_name(&element.name) {
            "bg" => part.bg = self.background(&element),
            "clrMap" => part.clr_map = Some(element),
            "clrMapOvr" => part.clr_map_ovr = Some(element),
            "txStyles" => part.tx_styles = Some(element),
            _ => self.object(&element, &on_slide),
        })?;
        let is_off = |name| raw_attr(&root, name).is_some_and(|shows| !crate::on_off(shows));
        Some(Part { hides_master: is_off("showMasterSp"), is_hidden: is_off("show"), places: self.places, items: self.items, ..part })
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
            let part = resolve_part_path(self.path, &rel.target);
            images.extend(media.picture(&part, &key, &mut || pkg.read_part(&part)).map(|picture| (key.clone(), picture)));
        }
        key
    }

    /// The same for a picture that fills.
    pub(super) fn fill_picture(&mut self, id: &str) -> Option<String> {
        self.rels.get(id)?;
        Some(self.picture(id))
    }

    /// The key of the chart `id`, whose part is kept.
    fn chart(&mut self, id: &str) -> Option<String> {
        let rel = self.rels.get(id)?;
        let key = chart_key(&self.keys, id);
        let Files { pkg, media, charts, keys, .. } = &mut *self.files;
        if keys.insert(key.clone()) {
            let part = resolve_part_path(self.path, &rel.target);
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
            if self.slide.is_none() && placeholder(element).is_some() {
                self.place(element, held);
                continue;
            }
            if member_is_hidden(element) {
                continue;
            }
            match xml_local_name(&element.name) {
                "grpSp" => self.group(element, held),
                "graphicFrame" => self.frame(element, held),
                "sp" => self.add(held, |reader| Some(What::Shape(Box::new(reader.shape(element, held))))),
                "cxnSp" => self.add(held, |reader| Some(What::Line(Box::new(reader.shape(element, held))))),
                "pic" => self.add(held, |reader| reader.pic(element).map(|pic| What::Picture(Box::new(pic)))),
                _ => {}
            }
        }
    }

    /// Keeps the placeholder `element` of a layout or a master, hidden or not. Only shapes are
    /// asked for.
    fn place(&mut self, element: &RawXmlElement, held: &Held) {
        if xml_local_name(&element.name) == "sp" && self.places.len() < MAX_PLACEHOLDERS && self.files.takes_one() {
            let sp = self.shape(element, held);
            let own = sp.own.map(|b| held.group.apply_box(b.off_x, b.off_y, b.ext_cx, b.ext_cy));
            self.places.push(Sp { own, ..sp });
        }
    }

    /// Adds the object that `read` gives, if the deck can have one more.
    fn add(&mut self, held: &Held, read: impl FnOnce(&mut Self) -> Option<What>) {
        if self.files.takes_one() {
            let what = read(self);
            self.items.extend(what.map(|what| Item { group: held.group, what }));
        }
    }

    /// The members of a group (`p:grpSp`, §19.3.1.22). One without a box holds them as what
    /// it is in would.
    fn group(&mut self, element: &RawXmlElement, held: &Held) {
        let props = child(element, "grpSpPr");
        let inner = props.and_then(xfrm_of).and_then(|(own, turn)| held.group.inside(own, child_space(props, own), turn));
        let inside = Held {
            group: inner.unwrap_or(held.group),
            fill: group_fill(props, held.fill.as_ref(), &mut |id| self.fill_picture(id)),
        };
        elements(element).for_each(|member| self.object(member, &inside));
    }

    fn shape(&mut self, element: &RawXmlElement, held: &Held) -> Sp {
        let sp_pr = child(element, "spPr");
        let mut props = sp_pr.and_then(|sp_pr| shape_props(sp_pr, held.fill.as_ref())).unwrap_or_default();
        let ph = placeholder(element);
        // Nothing draws the picture of a placeholder on a layout.
        let is_drawn = self.slide.is_some() || ph.is_none();
        key_picture(props.typed.fill_properties.as_deref_mut(), &mut |id| if is_drawn { self.fill_picture(id) } else { None });
        Sp {
            ph,
            own: sp_pr.and_then(xfrm_of).map(|(own, _)| own),
            props,
            style: child(element, "style").and_then(parse_as),
            body: child(element, "txBody").map(|body| self.body(body)),
            text_box: child(element, "txXfrm").and_then(box_and_turn),
            link: self.click(element),
        }
    }

    fn click(&self, element: &RawXmlElement) -> Option<Rc<str>> {
        self.links().of(&parse_as(member_click(element)?)?)
    }

    fn body(&mut self, element: &RawXmlElement) -> Body {
        let mut p: Vec<TextParagraph> = raw_children(element, "p").filter_map(parse_as).collect();
        keep_letters(&mut p, &mut self.letters);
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

    /// What a graphic frame holds (`p:graphicFrame`, §19.3.1.21): a table, a chart, a
    /// diagram or an embedded object (`p:oleObj`, §19.3.2.4), which shows the picture that
    /// its program has made of it.
    ///
    /// Declared: the picture of an object that has it in a drawing of the older kind
    /// (`p:oleObj@spid`, Part 4) is not shown.
    fn frame(&mut self, element: &RawXmlElement, held: &Held) {
        let own = xfrm_of(element);
        let (at, turn) = own.unwrap_or((EmuBox { off_x: 0, off_y: 0, ext_cx: 0, ext_cy: 0 }, Transform::default()));
        let mut found = Vec::new();
        let data = child(element, "graphic").and_then(|graphic| child(graphic, "graphicData"));
        data.into_iter().flat_map(elements).for_each(|inner| understood(inner, &mut found));
        for inner in found {
            match xml_local_name(&inner.name) {
                "tbl" => self.add(held, |reader| Some(What::Table(Box::new(reader.table(inner)?), at))),
                "chart" => self.add(held, |reader| Some(What::Chart(reader.chart(raw_attr(inner, "id")?)?, at, turn))),
                "oleObj" => self.add(held, |reader| {
                    let pic = reader.pic(child(inner, "pic")?)?;
                    // The frame says where the object is.
                    Some(What::Picture(Box::new(Pic { own: own.map(|(at, _)| at).or(pic.own), ..pic })))
                }),
                "relIds" => {
                    self.diagram(inner, at, &held.group);
                }
                _ => {}
            }
        }
    }

    fn table(&mut self, element: &RawXmlElement) -> Option<CTTable> {
        let mut table: CTTable = parse_as(element)?;
        key_picture(table.tbl_pr.as_mut().and_then(|pr| pr.fill_properties.as_deref_mut()), &mut |id| self.fill_picture(id));
        for row in &mut table.tr {
            row.tc.truncate(self.files.left);
            self.files.left -= row.tc.len();
            for cell in &mut row.tc {
                key_picture(cell.tc_pr.as_mut().and_then(|pr| pr.fill_properties.as_deref_mut()), &mut |id| self.fill_picture(id));
                if let Some(text) = &mut cell.tx_body {
                    keep_letters(&mut text.p, &mut self.letters);
                    settle_links(&mut text.p, &|click| self.links().of(click));
                }
            }
        }
        Some(table)
    }

    /// The shapes of a diagram whose parts `rel_ids` names (`dgm:relIds`, §21.4.2.22), laid
    /// over its frame `at`. They are those that the program which saved the deck has drawn
    /// (`dsp:drawing`, MS-ODRAWXML). Declared: a diagram without such a drawing is not
    /// laid out, so it is empty, and groups in the drawing are not read.
    fn diagram(&mut self, rel_ids: &RawXmlElement, at: EmuBox, group: &GroupTransform) -> Option<()> {
        let data = resolve_part_path(self.path, &self.rels.get(raw_attr(rel_ids, "dm")?)?.target);
        // The drawing is a relationship of the slide, which the data name.
        let rel = self.rels.get(&drawing_id(&self.files.read(&data)?)?).filter(|rel| rel.relationship_type == REL_DIAGRAM_DRAWING)?;
        let path = resolve_part_path(self.path, &rel.target);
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
        let mut reader = Reader { keys: path.clone(), letters: self.letters, ..Reader::of(self.files, &path, self.slide) };
        let held = Held { group, fill: None };
        shapes.iter().for_each(|shape| reader.object(shape, &held));
        let Reader { items, letters, .. } = reader;
        self.items.extend(items);
        self.letters = letters;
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

/// Which placeholder an object is.
fn placeholder(element: &RawXmlElement) -> Option<Ph> {
    ph_of(elements(element).find(|e| xml_local_name(&e.name).starts_with("nv"))?)
}

/// Which placeholder the object with the properties `nv` is (`p:nvPr/p:ph`).
pub(super) fn ph_of(nv: &RawXmlElement) -> Option<Ph> {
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
