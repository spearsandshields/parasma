//! What lies on a sheet by its legacy drawing (`legacyDrawing`, Part 4 §15.4.1.1): VML shapes, each
//! with the data of what it stands for (`x:ClientData`, Part 4 §19.4.2.12). A note that always
//! shows is one, and so are the pictures of an embedded object and of an ActiveX control, and a
//! form control. Each is one more object of the sheet, and [`super::objects`] puts it there and
//! paints it.
//!
//! The shape of a note that shows only under the pointer is passed over, however many there are.
//!
//! Declared: what newer files say once more in other places is not read, how a note is anchored
//! and printed (`commentPr`, §18.7.5) and which state a control is in (the part that a `control`
//! names). The shape says it too, and older files have only that.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use ooxml_xml::{RawXmlElement, RawXmlNode};

use super::controls::{bar, caption_sides, Control, Slider, FACE, LINE_AT, SIZE_PT};
use super::drawings::image_key;
use super::format::CellFont;
use super::heads::{is_head, MOST_HEADS};
use super::model::{MAX_ADDRESSABLE_COL, MAX_ADDRESSABLE_ROW};
use super::notes::{tags, Tag};
use super::objects::{place_between, AnchorPoint, Common, Place, Shape, SheetObject, What};
use super::prints::Prints;
use super::shape_text::{Held, Piece, ShapeText};
use super::text::CellString;
use super::SmlRenderer;
use crate::engine::geom::Insets;
use crate::engine::images::{ImageBytes, MediaParts};
use crate::engine::opc;
use crate::engine::raw_xml::{child, raw_attr, xml_local_name};
use crate::engine::typed_xml::read_raw;
use crate::engine::units::EMU_PER_PX;
use crate::engine::vml::{imagedata_rel_id, insets, vml_color, VmlKind, VmlShape, VmlShapeTypes};

const REL_VML: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/vmlDrawing";

/// The most shapes that a workbook has from its legacy drawings. Each takes about 5 KB.
/// Declared: those after them are left out.
pub(super) const MAX_ATTACHED: usize = 20_000;

/// The most cells that the lists of a workbook show, and the most lines of one. Declared: the
/// others are empty.
pub(super) const MAX_ITEMS: usize = 2_000;
const MAX_LINES: usize = 100;
/// The most bytes of names that are searched for the cells of those lists. Declared: lists after
/// that are empty.
const MAX_SEARCHED: usize = 256 * 1024 * 1024;

impl SmlRenderer {
    /// Adds what lies on the sheets by their legacy drawings, above what their drawings have, and
    /// the pictures of their headers and footers. A part that was read before counts towards
    /// `most_repeated` bytes, and once those are spent it is left out.
    ///
    /// Declared: an object of the legacy drawing lies above one of the drawing. In the file they
    /// are in two lists, and nothing says how they go together.
    pub(super) fn read_attached(&mut self, pkg: &mut opc::OpcPackage<'_>, common: &Rc<Common>, most_repeated: usize) {
        let (mut seen, mut repeated, mut left) = (HashSet::new(), 0, MAX_ATTACHED);
        let (mut pictures, mut heads) = (Pictures::default(), Vec::new());
        // A note that names no font has the one of the cells.
        let plain = Rc::new(CellFont::read(&Default::default(), &self.normal_font, &self.color_ctx));
        let mut items = Items { left: MAX_ITEMS, searched: 0 };
        for (own, index) in self.indexes.iter().enumerate() {
            if left == 0 {
                break;
            }
            let Some(sheet) = self.book.sheet_part(pkg, index.place) else { continue };
            let rels = pkg.rels(&sheet);
            if rels.get_all_by_type(REL_VML).next().is_none() {
                continue;
            }
            let tail = Tail::read(&index.xml[index.sheet_data.end..]);
            let mut part = |pkg: &mut opc::OpcPackage<'_>, id: &str| {
                let rel = rels.get(id).filter(|rel| rel.relationship_type == REL_VML)?;
                let path = opc::resolve_part_path(&sheet, &rel.target);
                let again = !seen.insert(path.clone());
                let xml = if again && repeated > most_repeated { None } else { pkg.read_part(&path) }?;
                repeated += if again { xml.len() } else { 0 };
                Some((path, xml))
            };
            if let Some((path, xml)) = part(pkg, &tail.of_heads) {
                let (types, shapes) = shapes(&xml, MOST_HEADS, &|open| open.tag.attr("id").is_some_and(is_head));
                let rels = pkg.rels(&path);
                let mut key = |id: &str| {
                    let rel = rels.get(id)?;
                    let key = image_key(index.place, &format!("hf/{id}"));
                    pictures.add(pkg, (&path, &rel.target), &key, &mut self.images);
                    Some(key)
                };
                let mut with_pictures = (*index.prints.heads).clone();
                with_pictures.take_pictures(&shapes, &VmlShapeTypes::new(&types), &mut key);
                heads.push((own, Rc::new(with_pictures)));
            }

            let Some((path, xml)) = part(pkg, &tail.drawing) else { continue };
            // Nothing is made of a note that hides.
            let (types, shapes) = shapes(&xml, left, &|open| open.has_data && !open.hides);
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
                let drawn = |look, control, text| What::Shape(Rc::new(Shape::legacy(look, control, text, common)));
                match shape.data("ObjectType").unwrap_or_default() {
                    "Note" => {
                        let Some(text) = shape.cell().and_then(|cell| index.notes.show(cell)) else { continue };
                        add(tail.prints_notes, drawn(look, None, shape.note(&text, &plain)));
                    }
                    _ if look.style.hidden => {}
                    "Pict" => {
                        let VmlKind::Picture(image) = look.kind else { continue };
                        let Some(rel) = imagedata_rel_id(image).and_then(|id| rels.get(id)) else { continue };
                        // The ids of this part can be those of the drawing.
                        let key = image_key(index.place, &format!("vml/{}", rel.id));
                        pictures.add(pkg, (&path, &rel.target), &key, &mut self.images);
                        let picture = What::Picture { key, style: look.picture_style() };
                        // What the picture leaves free is in the colour of the shape. Its line
                        // is that of the picture.
                        if look.fill.on {
                            look.stroke.on = false;
                            add(prints, drawn(look, None, None));
                        }
                        add(prints, picture);
                    }
                    kind => {
                        let (control, text) = match kind {
                            "Drop" | "List" => shape.lines(&mut |range, from, most| items.of(self, own, range, from, most)),
                            _ => (shape.control(kind), shape.caption(kind)),
                        };
                        if control.as_ref().is_some_and(|control| !control.has_shape()) {
                            (look.fill.on, look.stroke.on) = (false, false);
                        }
                        add(prints, drawn(look, control, text));
                    }
                }
            }
            if !more.is_empty() {
                let drawn = self.drawings.entry(index.name.to_string()).or_default();
                *drawn = drawn.iter().cloned().chain(more).collect();
            }
        }
        for (own, heads) in heads {
            let prints = &mut self.indexes[own].prints;
            *prints = Rc::new(Prints { heads, ..(**prints).clone() });
        }
    }
}

/// The pictures that were read for a workbook.
#[derive(Default)]
struct Pictures {
    kept: HashSet<String>,
    media: MediaParts,
}

impl Pictures {
    /// Adds the picture at `target`, as the part `part` names it, to `images` by the key `key`,
    /// once.
    fn add(&mut self, pkg: &mut opc::OpcPackage<'_>, (part, target): (&str, &str), key: &str, images: &mut Vec<(String, ImageBytes)>) {
        if self.kept.insert(key.to_string()) {
            let path = opc::resolve_part_path(part, target);
            let image = self.media.picture(&path, key, &mut || pkg.read_part(&path));
            images.extend(image.map(|image| (key.to_string(), image)));
        }
    }
}

/// The texts of cells for the lists that show them.
struct Items {
    /// How many cells more the lists of the workbook can have.
    left: usize,
    searched: usize,
}

impl Items {
    /// The texts of `most` cells of the first column of `range`, as it is named on the sheet
    /// `own`, after the first `from`.
    fn of(&mut self, book: &SmlRenderer, own: usize, range: &str, from: usize, most: usize) -> Vec<String> {
        if self.left == 0 || self.searched > MAX_SEARCHED {
            return Vec::new();
        }
        // It can be a name, and what that stands for can be as long as all of them.
        self.searched += book.book.after_sheets.len();
        let goal = book.cells_of(own, range).and_then(|goal| Some((goal.sheet, goal.cells?)));
        let rows = goal.into_iter().flat_map(|(sheet, cells)| (cells.min_row..=cells.max_row).skip(from).map(move |row| (sheet, (row, cells.min_col))));
        let texts: Vec<_> = rows.take(most.min(self.left)).map(|(sheet, cell)| book.readout(sheet, cell).map_or(String::new(), |(.., text)| text)).collect();
        // One without cells counts too, or there could be any number of them.
        self.left -= texts.len().max(1);
        texts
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
    /// The relationship to the drawing with the pictures of the headers and footers.
    of_heads: String,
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
            b"legacyDrawingHF" => tail.of_heads = tag.attr("id").unwrap_or_default().to_string(),
            _ => {}
        });
        tail
    }
}

/// The shape or shape type of a VML drawing that begins with `tag` and has not ended yet.
struct Open<'a> {
    tag: Tag<'a>,
    has_data: bool,
    hides: bool,
}

/// The shapes of the VML drawing `xml` that `wants` takes, at most `most`, and the shape types
/// that they name.
///
/// Excel writes a `<br>` in a text without an end. Such a part is no XML, so each shape is read
/// by itself.
fn shapes(xml: &[u8], most: usize, wants: &dyn Fn(&Open) -> bool) -> (Vec<RawXmlElement>, Vec<RawXmlElement>) {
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
        (name, true, Some(shape)) if name == shape.tag.name => {
            let first = &shape.tag;
            let markup = &xml[first.at..tag.after];
            if name == b"shapetype" {
                types.extend(first.attr("id").map(|id| (id, markup)));
            } else if shapes.len() < most && wants(shape) {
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
            RawXmlNode::Text(text) | RawXmlNode::CData(text) => Some(text.trim()).filter(|text| !text.is_empty()),
            _ => None,
        });
        Some(value.unwrap_or_default())
    }

    fn number_of(&self, name: &str) -> Option<f64> {
        self.data(name)?.parse().ok().filter(|number: &f64| number.is_finite())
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
        let insets = insets(child(self.shape, "textbox").and_then(|textbox| raw_attr(textbox, "inset")));
        self.text(&pieces.collect::<Vec<_>>(), insets)
    }

    /// `pieces` as its text, held where its data says (Part 4 §19.4.2.60, §19.4.2.61).
    fn text(&self, pieces: &[Piece], insets: Insets) -> Option<ShapeText> {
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
        ShapeText::of(pieces, &Held { across, down, insets, wraps: true })
    }

    /// The caption of a control: the HTML in its text box (Part 4 §19.1.2.22).
    fn caption(&self, kind: &str) -> Option<ShapeText> {
        let mut pieces = Vec::new();
        html(child(self.shape, "textbox")?, Font::default(), &mut pieces);
        end_line(&mut pieces);
        // The end of the last line begins no other one.
        pieces.pop_if(|last| last.text == "\n");
        let (left, right) = caption_sides(kind);
        self.text(&pieces, Insets { left, top: 0.0, right, bottom: 0.0 })
    }

    /// What a control of that kind draws, `None` for one that is a shape with a text.
    fn control(&self, kind: &str) -> Option<Control> {
        let checked = || self.number_of("Checked").unwrap_or(0.0);
        let across = || self.data("Horiz").is_some_and(|value| !says_no(value));
        Some(match kind {
            "Checkbox" => Control::Check(Some(checked()).filter(|&state| state != 2.0).map(|state| state != 0.0)),
            "Radio" => Control::Radio(checked() != 0.0),
            "GBox" => Control::Group,
            "Spin" => Control::Spin { across: across() },
            "Scroll" => Control::Scroll { across: across(), slider: self.slider() },
            _ => return None,
        })
    }

    fn slider(&self) -> Slider {
        let number = |name| self.number_of(name).unwrap_or(0.0);
        Slider::of(number("Val"), number("Min"), number("Max"), number("Page"))
    }

    /// A drop-down with the item that is chosen in it (`x:Sel`, Part 4 §19.4.2.57), or a list
    /// with those from the one on that it is scrolled to. `cells` has the texts of a range
    /// (`x:FmlaRange`, Part 4 §19.4.2.29) after so many of them, and at most so many.
    fn lines(&self, cells: &mut dyn FnMut(&str, usize, usize) -> Vec<String>) -> (Option<Control>, Option<ShapeText>) {
        let range = self.data("FmlaRange").unwrap_or_default();
        let whole = |name| self.number_of(name).filter(|number| *number >= 0.0).map(|number| number as usize);
        let (chosen, bar) = (whole("Sel").unwrap_or(0), bar(self.number_of("Dx")));
        let (texts, down, control) = if self.data("ObjectType") == Some("List") {
            let first = whole("Val").unwrap_or(0);
            let texts = cells(range, first, MAX_LINES);
            // Of several that are chosen `x:Sel` has none.
            let several = self.data("MultiSel").filter(|_| self.data("SelType").is_some_and(|kind| kind != "Single"));
            let row = |one: usize| one.checked_sub(first.saturating_add(1)).filter(|&row| row < texts.len());
            let chosen: BTreeSet<_> = match several {
                Some(all) => all.split(',').filter_map(|one| row(one.trim().parse().ok()?)).collect(),
                None => row(chosen).into_iter().collect(),
            };
            (texts, "t", Control::List { bar, slider: self.slider(), chosen })
        } else {
            let text = chosen.checked_sub(1).map(|before| cells(range, before, 1));
            (text.unwrap_or_default(), "ctr", Control::Drop { bar })
        };
        let insets = Insets { left: LINE_AT, top: 0.0, right: bar, bottom: 0.0 };
        let text = ShapeText::of(&[Font::default().piece(texts.join("\n"))], &Held { across: "l", down, insets, wraps: false });
        (Some(control), text)
    }
}

/// The font of a part of a caption.
#[derive(Clone)]
struct Font<'a> {
    face: Cow<'a, str>,
    size_pt: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<String>,
}

impl Default for Font<'_> {
    fn default() -> Self {
        Font { face: FACE.into(), size_pt: SIZE_PT, bold: false, italic: false, underline: false, strike: false, color: None }
    }
}

impl<'a> Font<'a> {
    fn piece(&self, text: String) -> Piece<'a> {
        let Font { ref face, size_pt, bold, italic, underline, strike, ref color } = *self;
        Piece { text: text.into(), face: face.clone(), size_pt, bold, italic, underline, strike, color: color.clone().map(Cow::Owned) }
    }
}

/// Takes the space at the end of `line` away.
fn end_line(line: &mut Vec<Piece>) {
    if let Some(last) = line.last_mut().filter(|last| last.text.ends_with(' ')) {
        last.text.to_mut().pop();
    }
}

/// Adds the text in `element` to `out`, which is that of a caption so far. White space is that of
/// HTML: any of it is one space, and there is none at the ends of a line. The size of a `font` is
/// in twentieths of a point, which that of HTML is not.
fn html<'a>(element: &'a RawXmlElement, font: Font<'a>, out: &mut Vec<Piece<'a>>) {
    for node in &element.children {
        match node {
            RawXmlNode::Text(text) | RawXmlNode::CData(text) => {
                let mut ends_in_space = out.last().is_none_or(|last| last.text.ends_with([' ', '\n']));
                let mut line = String::new();
                for c in text.chars() {
                    let is_space = matches!(c, ' ' | '\t' | '\r' | '\n');
                    if !(is_space && ends_in_space) {
                        line.push(if is_space { ' ' } else { c });
                    }
                    ends_in_space = is_space;
                }
                if !line.is_empty() {
                    out.push(font.piece(line));
                }
            }
            RawXmlNode::Element(element) => {
                let mut font = font.clone();
                match xml_local_name(&element.name) {
                    // A `br` ends a line, and a `div` begins one, unless one has just begun.
                    name @ ("br" | "div") => {
                        end_line(out);
                        if name == "br" || out.last().is_some_and(|last| !last.text.ends_with('\n')) {
                            out.push(font.piece("\n".to_string()));
                        }
                    }
                    "b" => font.bold = true,
                    "i" => font.italic = true,
                    "u" => font.underline = true,
                    "s" => font.strike = true,
                    "font" => {
                        font.face = raw_attr(element, "face").map_or(font.face, |face| ooxml_xml::unescape(face));
                        let size = raw_attr(element, "size").and_then(|size| size.parse::<f64>().ok());
                        font.size_pt = size.map(|size| size / 20.0).filter(|size| (1.0..=409.0).contains(size)).unwrap_or(font.size_pt);
                        font.color = raw_attr(element, "color").and_then(vml_color).or(font.color);
                    }
                    _ => {}
                }
                html(element, font, out);
            }
            _ => {}
        }
    }
}
