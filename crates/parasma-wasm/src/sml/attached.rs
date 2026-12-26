//! What lies on a sheet by its legacy drawing (`legacyDrawing`, Part 4 §15.4.1.1): VML shapes, each
//! with the data of what it stands for (`x:ClientData`, Part 4 §19.4.2.12). A note that always
//! shows is one, and so are the pictures of an embedded object and of an ActiveX control. Each is
//! one more object of the sheet, and [`super::objects`] puts it there and paints it.
//!
//! The shape of a note that shows only under the pointer is passed over, however many there are.
//!
//! Declared: what newer files say once more in other places is not read, how a note is anchored
//! and printed (`commentPr`, §18.7.5). The shape says it too, and older files have only that.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ooxml_xml::{RawXmlElement, RawXmlNode};

use super::drawings::image_key;
use super::format::CellFont;
use super::model::{MAX_ADDRESSABLE_COL, MAX_ADDRESSABLE_ROW};
use super::notes::{tags, Tag};
use super::objects::{place_between, AnchorPoint, Common, Place, Shape, SheetObject, What};
use super::shape_text::{Held, Piece, ShapeText};
use super::text::CellString;
use super::SmlRenderer;
use crate::engine::images::MediaParts;
use crate::engine::opc;
use crate::engine::raw_xml::{child, raw_attr};
use crate::engine::typed_xml::read_raw;
use crate::engine::units::EMU_PER_PX;
use crate::engine::vml::{imagedata_rel_id, insets, VmlKind, VmlShape, VmlShapeTypes};

const REL_VML: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/vmlDrawing";

/// The most shapes that a workbook has from its legacy drawings. Each takes about 5 KB.
/// Declared: those after them are left out.
pub(super) const MAX_ATTACHED: usize = 20_000;

impl SmlRenderer {
    /// Adds what lies on the sheets by their legacy drawings, above what their drawings have. A
    /// part that was read before counts towards `most_repeated` bytes, and once those are spent
    /// it is left out.
    ///
    /// Declared: an object of the legacy drawing lies above one of the drawing. In the file they
    /// are in two lists, and nothing says how they go together.
    pub(super) fn read_attached(&mut self, pkg: &mut opc::OpcPackage<'_>, common: &Rc<Common>, most_repeated: usize) {
        let (mut seen, mut repeated, mut left) = (HashSet::new(), 0, MAX_ATTACHED);
        let (mut kept, mut media) = (HashSet::new(), MediaParts::default());
        // A note that names no font has the one of the cells.
        let plain = Rc::new(CellFont::read(&Default::default(), &self.normal_font, &self.color_ctx));
        for index in &self.indexes {
            if left == 0 {
                break;
            }
            let Some(sheet) = self.book.sheet_part(pkg, index.place) else { continue };
            let rels = pkg.rels(&sheet);
            if rels.get_all_by_type(REL_VML).next().is_none() {
                continue;
            }
            let tail = Tail::read(&index.xml[index.sheet_data.end..]);
            // Headers and footers have a part of this kind too.
            let Some(rel) = rels.get(&tail.drawing).filter(|rel| rel.relationship_type == REL_VML) else { continue };
            let path = opc::resolve_target(&sheet, &rel.target);
            let again = !seen.insert(path.clone());
            if again && repeated > most_repeated {
                continue;
            }
            let Some(xml) = pkg.read_part(&path) else { continue };
            repeated += if again { xml.len() } else { 0 };

            let (types, shapes) = shapes(&xml, left);
            left -= shapes.len();
            let types = VmlShapeTypes::new(&types);
            let rels = pkg.rels(&path);
            let mut more = Vec::new();
            for shape in shapes.iter().filter_map(Attached::of) {
                let place = shape.number().and_then(|number| tail.places.get(&number).copied());
                let Some(place) = place.or_else(|| shape.place()) else { continue };
                let mut look = VmlShape::read(shape.shape, &types);
                let prints = !shape.data("PrintObject").is_some_and(says_no);
                let mut add = |prints, what| more.push(SheetObject::attached(place, prints, what));
                match shape.data("ObjectType") {
                    Some("Note") => {
                        let Some(text) = shape.cell().and_then(|cell| index.notes.show(cell)) else { continue };
                        add(tail.prints_notes, What::Shape(Rc::new(Shape::legacy(look, shape.note(&text, &plain), common))));
                    }
                    Some("Pict") if !look.style.hidden => {
                        let VmlKind::Picture(image) = look.kind else { continue };
                        let Some(rel) = imagedata_rel_id(image).and_then(|id| rels.get(id)) else { continue };
                        // The ids of this part can be those of the drawing.
                        let key = image_key(index.place, &format!("vml/{}", rel.id));
                        if kept.insert(key.clone()) {
                            let path = opc::resolve_target(&path, &rel.target);
                            let image = media.picture(&path, &key, &mut || pkg.read_part(&path));
                            self.images.extend(image.map(|image| (key.clone(), image)));
                        }
                        let picture = What::Picture { key, style: look.picture_style() };
                        // What the picture leaves free is in the colour of the shape. Its line
                        // is that of the picture.
                        if look.fill.on {
                            look.stroke.on = false;
                            add(prints, What::Shape(Rc::new(Shape::legacy(look, None, common))));
                        }
                        add(prints, picture);
                    }
                    _ => {}
                }
            }
            if !more.is_empty() {
                let drawn = self.drawings.entry(index.name.to_string()).or_default();
                *drawn = drawn.iter().cloned().chain(more).collect();
            }
        }
    }
}

/// What a sheet says after its cells of what is in its legacy drawing.
#[derive(Default)]
struct Tail {
    /// The relationship to the drawing.
    drawing: String,
    /// Whether the notes that always show are on paper too (`pageSetup@cellComments`,
    /// §18.18.5). Declared: a list of all notes at the end (`atEnd`) is not made.
    prints_notes: bool,
    /// Where embedded objects and controls lie, by the numbers of their shapes (`oleObject`,
    /// §18.3.1.59, and `control`, §18.3.1.19, with the `anchor` in their properties).
    ///
    /// Such a place is in EMU and goes before the one in the shape, which is in pixels: the two
    /// differ where the screen that wrote them had others.
    places: HashMap<u32, Place>,
}

impl Tail {
    fn read(xml: &[u8]) -> Self {
        let mut tail = Tail::default();
        let (mut shape, mut begins) = (None, None);
        tags(xml, &mut |tag| match tag.name {
            b"legacyDrawing" => tail.drawing = tag.attr("id").unwrap_or_default().to_string(),
            b"control" | b"oleObject" => shape = tag.attr("shapeId").and_then(|id| id.parse().ok()),
            b"anchor" if !tag.ends => begins = Some(tag.at),
            b"anchor" => {
                let anchor = begins.take().and_then(|from| read_raw(&xml[from..tag.after]));
                tail.places.extend(shape.zip(anchor.as_ref().and_then(|anchor| place_between(anchor, None))));
            }
            b"pageSetup" => tail.prints_notes = tag.attr("cellComments") == Some("asDisplayed"),
            _ => {}
        });
        tail
    }
}

/// The shapes of the VML drawing `xml` that have data, at most `most`, and the shape types that
/// they name. Nothing is made of a note that hides.
///
/// Excel writes a `<br>` in a text without an end. Such a part is no XML, so each shape is read
/// by itself.
fn shapes(xml: &[u8], most: usize) -> (Vec<RawXmlElement>, Vec<RawXmlElement>) {
    /// The shape or shape type that begins with `tag` and has not ended yet.
    struct Open<'a> {
        tag: Tag<'a>,
        has_data: bool,
        hides: bool,
    }
    let mut open: Option<Open> = None;
    let (mut types, mut named) = (HashMap::new(), HashSet::new());
    let mut shapes = Vec::new();
    tags(xml, &mut |tag| match (tag.name, tag.ends, &mut open) {
        (b"shapetype" | b"shape" | b"rect" | b"roundrect" | b"oval" | b"line", false, None) if !tag.text.ends_with("/>") => {
            open = Some(Open { tag, has_data: false, hides: false });
        }
        (b"ClientData", false, Some(open)) => {
            open.has_data = true;
            open.hides = tag.attr("ObjectType") == Some("Note");
        }
        // A note without it hides (Part 4 §19.4.2.65).
        (b"Visible", false, Some(open)) => open.hides &= says_no(&tag.content(xml, 16)),
        (name, true, Some(Open { tag: first, has_data, hides })) if name == first.name => {
            let markup = &xml[first.at..tag.after];
            if name == b"shapetype" {
                types.extend(first.attr("id").map(|id| (id, markup)));
            } else if *has_data && !*hides && shapes.len() < most {
                named.extend(first.attr("type").map(|name| name.trim_start_matches('#')));
                shapes.extend(read_shape(markup));
            }
            open = None;
        }
        _ => {}
    });
    let types = named.into_iter().filter_map(|name| read_shape(types.get(name)?));
    (types.collect(), shapes)
}

/// Whether an element of `x:ClientData` with that text says no. One without any says yes
/// (Part 4 §20.1.2.6).
fn says_no(text: &str) -> bool {
    ["False", "false", "f", "F", "0"].contains(&text.trim())
}

fn read_shape(xml: &[u8]) -> Option<RawXmlElement> {
    let xml = String::from_utf8_lossy(xml);
    read_raw(if xml.contains("<br>") { Cow::Owned(xml.replace("<br>", "<br/>")) } else { xml }.as_bytes())
}

/// A shape with the data that is attached to it.
struct Attached<'a> {
    shape: &'a RawXmlElement,
    data: &'a RawXmlElement,
}

impl<'a> Attached<'a> {
    fn of(shape: &'a RawXmlElement) -> Option<Self> {
        Some(Attached { shape, data: child(shape, "ClientData")? })
    }

    /// The value `name` of its data.
    fn data(&self, name: &str) -> Option<&'a str> {
        if name == "ObjectType" {
            return raw_attr(self.data, name);
        }
        let value = child(self.data, name)?.children.iter().find_map(|node| match node {
            RawXmlNode::Text(text) => Some(text.trim()),
            _ => None,
        });
        Some(value.unwrap_or_default())
    }

    /// The number in its id, by which its sheet knows it.
    fn number(&self) -> Option<u32> {
        let id = raw_attr(self.shape, "spid").or_else(|| raw_attr(self.shape, "id"))?;
        id.rsplit_once("_s")?.1.parse().ok()
    }

    /// The cell that it belongs to, as row and column from 1.
    fn cell(&self) -> Option<(u32, u32)> {
        let number = |name| self.data(name)?.parse::<u32>().ok()?.checked_add(1);
        Some((number("Row")?, number("Column")?))
    }

    /// Where it lies (`x:Anchor`, Part 4 §19.4.2.3): from a point in a cell to another, each a
    /// column, how far right of its edge, a row and how far below its edge.
    ///
    /// Declared: these distances are pixels of the screen that wrote them, whose size the file
    /// does not have. They count as pixels of 1/96 inch.
    fn place(&self) -> Option<Place> {
        let numbers: Vec<i64> = self.data("Anchor")?.split(',').map_while(|number| number.trim().parse().ok()).collect();
        let point = |at: &[i64]| {
            let index = |i: i64, most: u32| u32::try_from(i).ok().filter(|&i| i <= most);
            let off = |px: i64| (px.clamp(-10_000, 10_000) as f64 * EMU_PER_PX) as i64;
            Some(AnchorPoint { col: index(at[0], MAX_ADDRESSABLE_COL)?, col_off: off(at[1]), row: index(at[2], MAX_ADDRESSABLE_ROW)?, row_off: off(at[3]) })
        };
        let from = point(numbers.get(..4)?)?;
        Some(Place::Cells { from, to: numbers.get(4..8).and_then(point), ext: None })
    }

    /// The text `text` of a note as its box shows it: what is too long for the box is cut off.
    fn note(&self, text: &CellString, plain: &Rc<CellFont>) -> Option<ShapeText> {
        let mut from = 0;
        let pieces = text.parts(plain).into_iter().map(|(end, font)| {
            let piece = Piece::of(&text[from..end], font);
            from = end;
            piece
        });
        let across = match self.data("TextHAlign") {
            Some("Center") => "ctr",
            Some("Right") => "r",
            Some("Justify") => "just",
            Some("Distributed") => "dist",
            _ => "l",
        };
        let down = match self.data("TextVAlign") {
            Some("Center") => "ctr",
            Some("Bottom") => "b",
            _ => "t",
        };
        let insets = insets(child(self.shape, "textbox").and_then(|textbox| raw_attr(textbox, "inset")));
        ShapeText::of(&pieces.collect::<Vec<_>>(), &Held { across, down, insets })
    }
}
