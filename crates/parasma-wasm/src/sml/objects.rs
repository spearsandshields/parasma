//! What is drawn on a sheet (SpreadsheetDrawing, §20.5): pictures, charts, shapes
//! and groups of them. A sheet has them in one list in the order of the file, and
//! that is how they lie on each other: the last one is on top.
//!
//! A [`DrawingReader`] reads the list from a drawing part. [`place`] puts it on a
//! sheet whose columns and rows have their sizes, [`place_on_page`] on one that has a
//! page instead, and [`in_view`] says which of it a part of the sheet shows. The grid
//! and paper share them all. [`super::shape_text`] has the text of the shapes.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use ooxml_dml::types::{STSchemeColorVal, ShapeStyle};
use ooxml_xml::RawXmlElement;
use quick_xml::events::Event;
use wasm_bindgen::JsValue;

use super::controls::Control;
use super::model::{MAX_ADDRESSABLE_COL, MAX_ADDRESSABLE_ROW};
use super::render::SearchHighlight;
use super::shape_text::{Holder, LaidText, ShapeText};
use crate::chart::ChartPaint;
use crate::cull::Rect;
use crate::engine::fonts::{parse_theme_fonts, FontCache, ThemeFonts};
use crate::engine::displaylist::DisplayList;
use crate::engine::fragment::SelRect;
use crate::engine::images::{as_shown, draw_picture, PictureStyle};
use crate::engine::paint::Painter;
use crate::engine::raw_shape::{child_space, emu_pair, group_fill, key_picture, member_click, member_is_hidden, pic_style, scheme_hex, shape_props, xfrm_of};
use crate::engine::raw_xml::{child, elements, own_text, raw_attr, understood, xml_local_name};
use crate::engine::selected::ObjectHit;
use crate::engine::shape::{has_reflection, GroupFill, ShapePaint, ShapeProps};
use crate::engine::text_body::BodyTheme;
use crate::engine::transform::{EmuBox, GroupTransform, Transform, Xywh};
use crate::engine::typed_xml::{parse_as, xml_reader};
use crate::engine::units::{emu_to_px, EMU_PER_PX};
use crate::engine::vml::VmlShape;
use crate::SearchOpts;

/// The most objects that a sheet has, those in its groups among them. Each takes about
/// 2 KB. Declared: those after them are left out.
pub(crate) const MAX_OBJECTS: usize = 100_000;

/// The most objects that a view draws. Declared: where more of them lie in it, it shows
/// the topmost.
pub(crate) const MAX_IN_VIEW: usize = 10_000;

/// How far beyond a view a shape is looked at, px, for what it draws past its frame: half
/// its line, line ends, a shadow and a text that is too large for it. Only then is it
/// known how far they really reach. Declared: what reaches further shows only while the
/// frame is nearer than that, but for a reflection.
const REACH: f64 = 256.0;

/// The most letters of shapes that a view draws, those of the topmost first, three times
/// what a large window has room for. To lay them out takes less than half a second.
/// Declared: where more of them lie in it, the shapes below have no text.
pub(crate) const MAX_LETTERS_IN_VIEW: usize = 64 * 1024;

/// How many letters stay laid out. When there are more, all are dropped, and those that
/// show are laid out again.
pub(crate) const MAX_LETTERS_LAID: usize = 1024 * 1024;

// ─── What the file has ───────────────────────────────────────────────────────

/// A point in a cell (§20.5.2.15, §20.5.2.32): its column and row, from 0, and how far
/// it is from their edges, EMU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AnchorPoint {
    pub(crate) col: u32,
    pub(crate) col_off: i64,
    pub(crate) row: u32,
    pub(crate) row_off: i64,
}

/// Where an object lies, sizes in EMU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Place {
    /// From a point in a cell to another (§20.5.2.33), or as large as `ext` (§20.5.2.24).
    Cells { from: AnchorPoint, to: Option<AnchorPoint>, ext: Option<(i64, i64)> },
    /// From a point on the sheet (§20.5.2.1).
    At { pos: (i64, i64), ext: (i64, i64) },
}

/// One anchor of a drawing with what it holds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetObject {
    pub(crate) place: Place,
    /// Whether paper has it too (`xdr:clientData@fPrintsWithSheet`, §20.5.2.3).
    pub(crate) prints: bool,
    pub(crate) what: Member,
}

/// An object with its own box and turn (`a:xfrm`, §20.1.7.6), which say where it lies
/// if it is in a group.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Member {
    own: EmuBox,
    turn: Transform,
    /// Where a click on it goes (`a:hlinkClick`), or on the group that it is in.
    link: Option<Rc<str>>,
    pub(crate) what: What,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum What {
    /// A picture (§20.5.2.25) by the key of its bytes ([`super::drawings::image_key`]).
    Picture { key: String, style: Option<Box<PictureStyle>> },
    /// A chart (§20.5.2.16) by the key of its part ([`super::drawings::chart_key`]).
    Chart(String),
    /// A shape (§20.5.2.29) or a connector (§20.5.2.13).
    Shape(Rc<Shape>),
    /// A group (§20.5.2.17): the space that its members have their boxes in, and they.
    Group { space: EmuBox, members: Vec<Member> },
}

/// A shape as the file has it.
#[derive(Debug)]
pub(crate) struct Shape {
    look: Look,
    style: Option<ShapeStyle>,
    text: Option<ShapeText>,
    common: Rc<Common>,
}

/// What a shape looks like, but for its style and its text.
enum Look {
    /// `None` where its properties do not parse. Such a shape has no fill and no line.
    Drawing(Option<ShapeProps>),
    /// Of a legacy drawing (Part 4 §19.1.2), and what a control draws in it.
    Vml(Box<VmlShape<'static>>, Option<Control>),
}

impl std::fmt::Debug for Look {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Look::Drawing(props) => f.debug_tuple("Drawing").field(props).finish(),
            Look::Vml(_, control) => f.debug_tuple("Vml").field(control).finish(),
        }
    }
}

impl Shape {
    fn has_reflection(&self) -> bool {
        let format = self.common.theme.format_scheme.as_deref();
        matches!(&self.look, Look::Drawing(Some(props)) if has_reflection(&props.typed, self.style.as_ref(), format))
    }

    /// One of a legacy drawing.
    pub(super) fn legacy(look: VmlShape, control: Option<Control>, text: Option<ShapeText>, common: &Rc<Common>) -> Self {
        Shape { look: Look::Vml(Box::new(look.bare()), control), style: None, text, common: common.clone() }
    }

    fn control(&self) -> Option<&Control> {
        match &self.look {
            Look::Vml(_, control) => control.as_ref(),
            Look::Drawing(_) => None,
        }
    }
}

impl SheetObject {
    /// One of a legacy drawing. Declared: it does not turn, as Excel lets nobody turn one.
    pub(super) fn attached(place: Place, prints: bool, what: What) -> Self {
        let own = EmuBox { off_x: 0, off_y: 0, ext_cx: 0, ext_cy: 0 };
        SheetObject { place, prints, what: Member { own, turn: Transform::default(), link: None, what } }
    }
}

/// What the shapes of a workbook have in common.
#[derive(Debug)]
pub(crate) struct Common {
    theme: ThemeFonts,
    /// The same theme as a text uses it.
    text_theme: Rc<BodyTheme>,
    /// Those whose text is laid out, and how many letters they have.
    laid: RefCell<(Vec<Weak<PlacedShape>>, usize)>,
}

impl Common {
    /// For a workbook with the theme part `theme`, which `text_theme` is as well.
    pub(crate) fn new(theme: &str, text_theme: &Rc<BodyTheme>) -> Rc<Self> {
        Rc::new(Common { theme: parse_theme_fonts(theme, None), text_theme: text_theme.clone(), laid: RefCell::default() })
    }

    /// Count the `letters` of `shape`, whose text is laid out now. If they are too many
    /// with those before, these lose theirs.
    fn count(&self, shape: &Rc<PlacedShape>, letters: usize) {
        let (shapes, laid) = &mut *self.laid.borrow_mut();
        if *laid + letters > MAX_LETTERS_LAID {
            shapes.drain(..).filter_map(|shape| shape.upgrade()).for_each(|shape| drop(shape.text.take()));
            *laid = 0;
        }
        shapes.push(Rc::downgrade(shape));
        *laid += letters;
    }
}

/// Two are equal if they are the same one: its types cannot be compared.
impl PartialEq for Shape {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

/// What a relationship of a drawing part leads to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Part {
    Picture,
    Chart,
}

/// Reads the objects of one sheet.
pub(crate) struct DrawingReader<'a> {
    pub(crate) common: &'a Rc<Common>,
    /// The key for the picture or chart that a relationship id leads to. `None` leaves
    /// the object out.
    pub(crate) key: &'a mut dyn FnMut(Part, &str) -> Option<String>,
    /// The link that a relationship id leads to.
    pub(crate) link: &'a dyn Fn(&str) -> Option<Rc<str>>,
    /// How many objects more the sheet can have.
    pub(crate) left: usize,
}

impl DrawingReader<'_> {
    /// The objects of the drawing part `xml` (`xdr:wsDr`, §20.5.2.35) in its order. An
    /// anchor that nests deeper than the parser goes is left out.
    pub(crate) fn read(&mut self, xml: &[u8]) -> Vec<SheetObject> {
        let mut objects = Vec::new();
        let mut reader = xml_reader(xml);
        let (mut buf, mut rest) = (Vec::new(), Vec::new());
        while let Ok(event) = reader.read_event_into(&mut buf) {
            match event {
                Event::Eof => break,
                Event::Start(e) if e.local_name().as_ref() != b"wsDr" => match RawXmlElement::from_reader(&mut reader, &e) {
                    Ok(anchor) => self.anchor(&anchor, &mut objects),
                    Err(_) if reader.read_to_end_into(e.name(), &mut rest).is_ok() => rest.clear(),
                    Err(_) => break,
                },
                _ => {}
            }
            buf.clear();
            if self.left == 0 {
                break;
            }
        }
        objects
    }

    fn anchor(&mut self, element: &RawXmlElement, objects: &mut Vec<SheetObject>) {
        let mut anchors = Vec::new();
        understood(element, &mut anchors);
        for anchor in anchors {
            let ext = child(anchor, "ext").map(|ext| emu_pair(ext, "cx", "cy"));
            let place = match xml_local_name(&anchor.name) {
                "twoCellAnchor" | "oneCellAnchor" => place_between(anchor, ext),
                "absoluteAnchor" => child(anchor, "pos").zip(ext).map(|(pos, ext)| Place::At { pos: emu_pair(pos, "x", "y"), ext }),
                _ => None,
            };
            let Some(place) = place else { continue };
            let prints = child(anchor, "clientData").and_then(|data| raw_attr(data, "fPrintsWithSheet")).is_none_or(crate::on_off);
            // An anchor holds one object.
            let mut held = Vec::new();
            elements(anchor).for_each(|element| understood(element, &mut held));
            if let Some(what) = held.into_iter().find_map(|element| self.member(element, None, None)) {
                objects.push(SheetObject { place, prints, what });
            }
        }
    }

    /// What `element` draws: nothing if it is hidden, no object, or one that cannot be
    /// drawn, like a diagram. `fill` is the fill that its group gives a member
    /// that asks for it (`a:grpFill`, §20.1.8.35), and `group_link` the link of its group,
    /// for one that has none.
    fn member(&mut self, element: &RawXmlElement, fill: Option<&Rc<GroupFill>>, group_link: Option<&Rc<str>>) -> Option<Member> {
        if self.left == 0 || member_is_hidden(element) {
            return None;
        }
        let name = xml_local_name(&element.name);
        let props = match name {
            "grpSp" => child(element, "grpSpPr"),
            // The transform of a graphic frame is its own child.
            "graphicFrame" => Some(element),
            "pic" | "sp" | "cxnSp" => child(element, "spPr"),
            _ => return None,
        };
        self.left -= 1;
        let turn = props.and_then(|props| child(props, "xfrm")).map(|xfrm| Transform::from_attrs(|name| raw_attr(xfrm, name)));
        let turn = turn.unwrap_or_default();
        let own = props.and_then(xfrm_of).map_or(EmuBox { off_x: 0, off_y: 0, ext_cx: 0, ext_cy: 0 }, |(own, _)| own);
        let link = member_click(element).and_then(|click| raw_attr(click, "id")).and_then(self.link).or_else(|| group_link.cloned());
        let what = match name {
            "pic" => {
                let blip = child(element, "blipFill").and_then(|fill| child(fill, "blip"))?;
                let key = (self.key)(Part::Picture, raw_attr(blip, "embed")?)?;
                What::Picture { key, style: pic_style(element, Some(turn), &self.common.theme) }
            }
            "graphicFrame" => {
                let chart = ["graphic", "graphicData", "chart"].iter().try_fold(element, |element, name| child(element, name))?;
                What::Chart((self.key)(Part::Chart, raw_attr(chart, "id")?)?)
            }
            "grpSp" => {
                let fill = group_fill(props, fill, &mut |id| (self.key)(Part::Picture, id));
                let mut held = Vec::new();
                elements(element).for_each(|element| understood(element, &mut held));
                let members = held.into_iter().filter_map(|element| self.member(element, fill.as_ref(), link.as_ref())).collect();
                What::Group { space: child_space(props, own), members }
            }
            _ => What::Shape(Rc::new(self.shape(element, fill))),
        };
        Some(Member { own, turn, link, what })
    }

    fn shape(&mut self, element: &RawXmlElement, fill: Option<&Rc<GroupFill>>) -> Shape {
        let mut props = match child(element, "spPr") {
            Some(sp_pr) => shape_props(sp_pr, fill),
            None => Some(ShapeProps::default()),
        };
        // A picture that fills it (§20.1.8.14) is drawn by its key, like any other.
        key_picture(props.as_mut().and_then(|props| props.typed.fill_properties.as_deref_mut()), &mut |id| (self.key)(Part::Picture, id));
        let style = child(element, "style").and_then(parse_as);
        Shape { look: Look::Drawing(props), style, text: ShapeText::read(element, self.link), common: self.common.clone() }
    }
}

/// Hands `add` the name of each face that the texts of `objects` ask for.
pub(crate) fn faces(objects: &[SheetObject], add: &mut dyn FnMut(String)) {
    fn of_member(member: &Member, add: &mut dyn FnMut(String)) {
        match &member.what {
            What::Group { members, .. } => members.iter().for_each(|member| of_member(member, add)),
            What::Shape(shape) => {
                if let Some(text) = &shape.text {
                    text.faces(shape.style.as_ref(), &shape.common.text_theme, add);
                }
            }
            What::Picture { .. } | What::Chart(_) => {}
        }
    }
    objects.iter().for_each(|object| of_member(&object.what, add));
}

/// The place that the `xdr:from` and the `xdr:to` in `anchor` name, or the first and `ext`.
pub(super) fn place_between(anchor: &RawXmlElement, ext: Option<(i64, i64)>) -> Option<Place> {
    let point = |name| child(anchor, name).and_then(anchor_point);
    Some(Place::Cells { from: point("from")?, to: point("to"), ext })
}

/// The point that `xdr:from` or `xdr:to` names, `None` if it is not on a sheet.
///
/// ECMA-376 sets no limit: `ST_ColID` (§20.5.3.1) and `ST_RowID` (§20.5.3.3) only have a
/// lowest value, 0. The limit is that of the references to cells, and such a point is
/// left out like they are, for the reason that [`MAX_ADDRESSABLE_COL`] gives. A place is
/// found by going over the columns up to it, so this also keeps that short.
///
/// The point can be one past the last column or row, where a picture ends that reaches
/// the edge of the sheet.
fn anchor_point(element: &RawXmlElement) -> Option<AnchorPoint> {
    let text = |name| child(element, name).map(own_text);
    let index = |name, most| text(name)?.trim().parse().ok().filter(|&i: &u32| i <= most);
    let offset = |name| text(name).and_then(|text| text.trim().parse().ok()).unwrap_or(0);
    Some(AnchorPoint {
        col: index("col", MAX_ADDRESSABLE_COL)?,
        col_off: offset("colOff"),
        row: index("row", MAX_ADDRESSABLE_ROW)?,
        row_off: offset("rowOff"),
    })
}

// ─── What lies on a sheet ────────────────────────────────────────────────────

/// An object on a sheet or on a page, px from the corner of its content. One that a page
/// break or a pane cuts has its whole frame on both sides.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageObject {
    /// Where it lies before it turns.
    pub(crate) frame: Xywh,
    pub(crate) turn: Transform,
    pub(crate) prints: bool,
    link: Option<Rc<str>>,
    /// Which of the pictures or charts of the sheet with its key it is, from 0. A page has
    /// only some of them, and each keeps its number.
    index: usize,
    pub(crate) what: Placed,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Placed {
    Picture { key: String, style: Option<Box<PictureStyle>> },
    Chart(String),
    /// Shared by the pages and panes that it lies on, so that it is made ready once.
    Shape(Rc<PlacedShape>),
}

/// A shape in its size.
#[derive(Debug)]
pub(crate) struct PlacedShape {
    shape: Rc<Shape>,
    size: (f64, f64),
    turn: Transform,
    paint: OnceCell<ShapePaint>,
    text: RefCell<Option<Rc<LaidText>>>,
    /// What was looked for last in the text, and the boxes that have it.
    found: RefCell<Option<LastFound>>,
}

type LastFound = (String, SearchOpts, Rc<[Xywh]>);

/// Whether what they draw is ready makes no difference.
impl PartialEq for PlacedShape {
    fn eq(&self, other: &Self) -> bool {
        (&self.shape, self.size, self.turn) == (&other.shape, other.size, other.turn)
    }
}

/// Put `objects` on their sheet, which begins at A1. `col_px` is the width of a column,
/// and `row_top` how far below the top of the sheet a row begins, both from 1.
pub(crate) fn place(objects: &[SheetObject], col_px: &dyn Fn(u32) -> f64, row_top: &dyn Fn(u32) -> f64) -> Vec<PageObject> {
    if objects.is_empty() {
        return Vec::new();
    }
    let last = objects.iter().map(|object| match object.place {
        // The right edge of the column counts too.
        Place::Cells { from, to, .. } => from.col.max(to.map_or(0, |to| to.col)) + 1,
        Place::At { .. } => 0,
    });
    // The left edges of the columns from 0.
    let last = last.max().unwrap_or_default().min(MAX_ADDRESSABLE_COL + 1);
    let mut edges = vec![0.0];
    let mut x = 0.0;
    for col in 1..=last {
        x += col_px(col);
        edges.push(x);
    }
    let left = |col: u32| edges[col as usize];
    let top = |row: u32| row_top(row + 1);

    let mut out = Vec::with_capacity(objects.len());
    for object in objects {
        if let Some(frame) = frame_of(object, &left, &top) {
            put(&object.what, frame, object.what.turn, object.prints, &mut out);
        }
    }
    number(&mut out);
    out
}

/// Tell those with the same key apart.
fn number(objects: &mut [PageObject]) {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for object in objects {
        if let Some(key) = object.key() {
            let next = seen.entry(key.to_string()).or_default();
            object.index = *next;
            *next += 1;
        }
    }
}

/// Put `objects` on the page of a chart sheet, which has `room` for them inside its margins.
///
/// The chart takes all of it: see [`super::chart_sheet`]. Declared, and not seen in Excel:
/// - Several charts take it together, and share it as they share the box around them.
/// - What else is on the page keeps its place and its share of that box. The text of a
///   shape keeps its size.
/// - An anchor that names cells counts them as 64 by 20 pixels, for the sheet has none.
pub(crate) fn place_on_page(objects: &[SheetObject], room: (f64, f64)) -> Vec<PageObject> {
    let page = (0.0, 0.0, room.0, room.1);
    let frame = |object| frame_of(object, &|col| f64::from(col) * 64.0, &|row| f64::from(row) * 20.0);
    let is_chart = |object: &&SheetObject| matches!(object.what.what, What::Chart(_));
    let charts = objects.iter().filter(is_chart).filter_map(frame);
    let ends = charts.map(|(x, y, w, h)| (x, y, x + w, y + h));
    let around = ends.reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
    let (x0, y0, x1, y1) = around.unwrap_or(page);
    let (across, down) = (room.0 / (x1 - x0), room.1 / (y1 - y0));

    let mut out = Vec::with_capacity(objects.len());
    for object in objects {
        let own = frame(object).map(|(x, y, w, h)| ((x - x0) * across, (y - y0) * down, w * across, h * down));
        if let Some(frame) = own.or_else(|| is_chart(&object).then_some(page)) {
            put(&object.what, frame, object.what.turn, object.prints, &mut out);
        }
    }
    number(&mut out);
    out
}

/// The frame of an object before it turns, `None` if it has no size. `left` and `top`
/// say where a column and a row begin, both from 0.
///
/// As seen in Excel:
/// - An offset that is larger than its cell ends at the edge of the cell, and so it is 0 in
///   a hidden one. One that is less than 0 counts.
/// - The point at the end counts, and not the size that the object says it has.
/// - The anchor of an object on its side is the box that it takes there, and so its frame
///   is the anchor stood on end about its middle. A turn by 45° to 135° or by 225° to
///   315° counts as one on its side, as with Word's drawings.
///
/// Declared, and not seen in Excel: a shape or a group is not there if hidden columns or
/// rows leave nothing of its anchor. A picture or a chart is, in its own size.
fn frame_of(object: &SheetObject, left: &dyn Fn(u32) -> f64, top: &dyn Fn(u32) -> f64) -> Option<Xywh> {
    let member = &object.what;
    let px = |(cx, cy): (i64, i64)| (emu_to_px(cx), emu_to_px(cy));
    let own = (member.own.ext_cx, member.own.ext_cy);
    let bitmap = matches!(member.what, What::Picture { .. } | What::Chart(_));
    // A line can be flat, if it says so itself.
    let has_size = |(w, h): (f64, f64)| {
        let along = |px: f64, own: i64| px > 0.0 || (!bitmap && px == 0.0 && own == 0);
        along(w, own.0) && along(h, own.1) && w + h > 0.0
    };
    let (x, y, sizes) = match object.place {
        Place::At { pos, ext } => {
            let (x, y) = px(pos);
            (left(0) + x, top(0) + y, [Some(px(ext)), None, None])
        }
        Place::Cells { from, to, ext } => {
            let within = |edge: &dyn Fn(u32) -> f64, cell: u32, off: i64| (edge(cell) + emu_to_px(off)).min(edge(cell + 1));
            let point = |at: AnchorPoint| (within(left, at.col, at.col_off), within(top, at.row, at.row_off));
            let (x, y) = point(from);
            let span = to.map(point).map(|(right, bottom)| (right - x, bottom - y));
            if let (Some(to), Some((w, h)), false) = (to, span, bitmap) {
                let gone_x = w <= 0.0 && (from.col, from.col_off) < (to.col, to.col_off);
                let gone_y = h <= 0.0 && (from.row, from.row_off) < (to.row, to.row_off);
                if gone_x || gone_y {
                    return None;
                }
            }
            (x, y, [span, ext.map(px), Some(px(own))])
        }
    };
    let (w, h) = sizes.into_iter().flatten().find(|&size| has_size(size))?;
    Some(if member.turn.on_end() { (x + (w - h) / 2.0, y + (h - w) / 2.0, h, w) } else { (x, y, w, h) })
}

/// Add what `member` draws to `out`, `frame` being where it lies before it turns.
///
/// Deviations, declared: a chart does not turn, not even with its group. The shadow of a
/// picture in a group turns with the picture and not with the group.
fn put(member: &Member, frame: Xywh, turn: Transform, prints: bool, out: &mut Vec<PageObject>) {
    let (x, y, w, h) = frame;
    let (turn, what) = match &member.what {
        What::Picture { .. } | What::Chart(_) if w <= 0.0 || h <= 0.0 => return,
        What::Picture { key, style } => {
            let mut style = style.clone();
            match &mut style {
                Some(style) => style.transform = turn,
                None => style = PictureStyle { transform: turn, ..Default::default() }.kept(),
            }
            (turn, Placed::Picture { key: key.clone(), style })
        }
        What::Chart(key) => (Transform::default(), Placed::Chart(key.clone())),
        What::Shape(shape) => {
            let shape = PlacedShape {
                shape: shape.clone(),
                size: (w, h),
                turn,
                paint: OnceCell::new(),
                text: RefCell::default(),
                found: RefCell::default(),
            };
            (turn, Placed::Shape(Rc::new(shape)))
        }
        What::Group { space, members } => {
            let emu = |px: f64| (px * EMU_PER_PX).round() as i64;
            let own = EmuBox { off_x: 0, off_y: 0, ext_cx: emu(w), ext_cy: emu(h) };
            if let Some(group) = GroupTransform::IDENTITY.inside(own, *space, turn) {
                put_members(members, &group, (x, y), prints, out);
            }
            return;
        }
    };
    out.push(PageObject { frame, turn, prints, link: member.link.clone(), index: 0, what });
}

/// [`put`] for the `members` of a group that begins at `corner`.
fn put_members(members: &[Member], group: &GroupTransform, corner: (f64, f64), prints: bool, out: &mut Vec<PageObject>) {
    for member in members {
        if let What::Group { space, members } = &member.what {
            if let Some(group) = group.inside(member.own, *space, member.turn) {
                put_members(members, &group, corner, prints, out);
            }
            continue;
        }
        let ((x, y, w, h), turn) = group.place(member.own, member.turn);
        if w > 0.0 || h > 0.0 {
            put(member, (corner.0 + x, corner.1 + y, w, h), turn, prints, out);
        }
    }
}

/// How far right and down `objects` reach.
pub(crate) fn far_corner<'a>(objects: impl IntoIterator<Item = &'a PageObject>) -> (f64, f64) {
    objects.into_iter().fold((0.0, 0.0), |(right, bottom), object| {
        let (x, y, w, h) = object.bounds();
        (f64::max(right, x + w), f64::max(bottom, y + h))
    })
}

/// An object that shows, and its text if it has one.
pub(crate) struct Shown<'a> {
    pub(crate) object: &'a PageObject,
    text: Option<Rc<LaidText>>,
    /// The boxes of the words in the text that a search found.
    found: Rc<[Xywh]>,
    /// The colour of the search, and how much of what is below shows through it.
    mark: (&'a str, f64),
}

/// Those of `objects` that show in `view`, at most the topmost [`MAX_IN_VIEW`], with at
/// most [`MAX_LETTERS_IN_VIEW`], and what `search` finds in them. They stay in their order.
pub(crate) fn in_view<'a>(objects: &'a [PageObject], view: &Rect, fonts: &FontCache, search: Option<&SearchHighlight<'a>>) -> Vec<Shown<'a>> {
    let near = objects.iter().rev().filter(|object| object.shows(view, object.room())).take(MAX_IN_VIEW);
    let mut left = Some(MAX_LETTERS_IN_VIEW);
    let mut seen = Vec::new();
    for object in near {
        let mut text = None;
        if let Placed::Shape(shape) = &object.what {
            left = left.and_then(|left| left.checked_sub(shape.letters()));
            text = left.and_then(|_| shape.text(fonts));
        }
        let reach = text.as_ref().map_or(0.0, |text| text.reach);
        if object.shows(view, object.ink().max(reach)) {
            let (found, mark) = match (&object.what, search) {
                (Placed::Shape(shape), Some(search)) if text.is_some() => {
                    (shape.found(search.needle, search.opts, fonts), search.color(search.active_shape.is_some_and(|active| shape.is(active))))
                }
                _ => Default::default(),
            };
            seen.push(Shown { object, text, found, mark });
        }
    }
    seen.reverse();
    seen
}

impl PageObject {
    /// The upright box that it covers.
    pub(crate) fn bounds(&self) -> Xywh {
        self.turn.bounds(self.frame)
    }

    /// The key of the picture or the chart that it is.
    pub(crate) fn key(&self) -> Option<&str> {
        match &self.what {
            Placed::Picture { key, .. } | Placed::Chart(key) => Some(key),
            Placed::Shape(_) => None,
        }
    }

    /// How it looks on the sheet, if it is a picture that its own bytes do not show
    /// ([`as_shown`]).
    pub(crate) fn as_shown(&self) -> Option<(DisplayList, (f64, f64))> {
        match &self.what {
            Placed::Picture { key, style } => as_shown(key, self.frame, self.turn, style.as_deref()),
            _ => None,
        }
    }

    /// The same one on a page that begins at `corner`.
    pub(crate) fn on_page(&self, corner: (f64, f64)) -> Self {
        let (x, y, w, h) = self.frame;
        PageObject { frame: (x - corner.0, y - corner.1, w, h), ..self.clone() }
    }

    /// Whether a page with the content `page` has it: a shape with what it draws past its
    /// frame, which can be a little on the next page. How far a text reaches is not known
    /// before it is laid out, so one that is near is there, and [`in_view`] looks again.
    pub(crate) fn is_on(&self, page: &Rect) -> bool {
        let (x, y, w, h) = self.bounds();
        match &self.what {
            Placed::Shape(shape) => self.shows(page, self.room()) && (shape.letters() > 0 || self.shows(page, self.ink())),
            _ => x < page.x1 && x + w > page.x0 && y < page.y1 && y + h > page.y0,
        }
    }

    /// Whether `view` meets it with `room` around it.
    fn shows(&self, view: &Rect, room: f64) -> bool {
        let (x, y, w, h) = self.bounds();
        view.intersects(x - room, y - room, x + w + room, y + h + room)
    }

    /// How far around it is looked for what it draws, before a shape is laid out.
    fn room(&self) -> f64 {
        match &self.what {
            Placed::Shape(shape) if shape.shape.has_reflection() => REACH.max(self.ink()),
            Placed::Shape(_) => REACH,
            Placed::Picture { .. } | Placed::Chart(_) => self.ink(),
        }
    }

    /// How far past its frame it draws, but for its text.
    fn ink(&self) -> f64 {
        match &self.what {
            Placed::Shape(shape) => shape.paint().ink_margin(shape.size),
            Placed::Picture { style, .. } => PictureStyle::margin(style.as_deref(), (self.frame.2, self.frame.3)),
            Placed::Chart(_) => 0.0,
        }
    }

    /// Whether a click at (`x`, `y`) is on it and on nothing below. It is not on a shape
    /// without a fill: such a frame, line or note on a chart leaves the chart to be
    /// selected.
    pub(crate) fn takes_click(&self, x: f64, y: f64) -> bool {
        let (left, top, w, h) = self.frame;
        match &self.what {
            Placed::Chart(_) => x >= left && x <= left + w && y >= top && y <= top + h,
            Placed::Picture { .. } => self.turn.contains(self.frame, x, y),
            Placed::Shape(shape) => self.turn.contains(self.frame, x, y) && shape.paint().fill.is_some(),
        }
    }
}

/// The picture or the chart that a hit names by its `key` and `index`, if it is one of
/// `objects`.
pub(crate) fn named<'a>(objects: &'a [PageObject], key: &str, index: usize) -> Option<&'a PageObject> {
    objects.iter().find(|object| object.index == index && object.key() == Some(key))
}

/// The picture or the chart that a click at (`x`, `y`) selects, `None` if there is none or
/// if a shape covers it there.
pub(crate) fn object_hit(objects: &[PageObject], (x, y): (f64, f64)) -> Option<ObjectHit> {
    let topmost = objects.iter().rev().find(|object| object.takes_click(x, y))?;
    let key = topmost.key()?;
    let kind = if matches!(topmost.what, Placed::Chart(_)) { "chart" } else { "picture" };
    let (x, y, w, h) = topmost.bounds();
    Some(ObjectHit { kind, key: key.to_string(), index: topmost.index, rect: SelRect { x, y, w, h } })
}

/// The link that a click at a point follows if one of `objects` is there, `Some(None)` if
/// that has none and covers what lies below, `None` if there is no object. The words in a
/// shape go before the shape, and the topmost object before the others.
///
/// Declared, and not seen in Excel: an object with a link takes a click anywhere in its
/// frame, a shape without a fill too, which people lay over a picture to make a part of it
/// a link.
pub(crate) fn link_at(objects: &[PageObject], (x, y): (f64, f64), fonts: &FontCache) -> Option<Option<Rc<str>>> {
    let point = Rect { x0: x, y0: y, x1: x, y1: y };
    in_view(objects, &point, fonts, None).into_iter().rev().find_map(|Shown { object, text, .. }| {
        let words = text.and_then(|text| text.link_at(object.frame, (x, y)));
        let own = || object.link.clone().filter(|_| object.turn.contains(object.frame, x, y));
        words.or_else(own).map(Some).or_else(|| object.takes_click(x, y).then_some(None))
    })
}

impl Shown<'_> {
    /// Draw it on a sheet whose content begins at `origin`.
    pub(crate) fn paint(&self, p: &dyn Painter, origin: (f64, f64), charts: &ChartPaint) -> Result<(), JsValue> {
        let (x, y, w, h) = self.object.frame;
        let at = (origin.0 + x, origin.1 + y, w, h);
        match &self.object.what {
            Placed::Picture { key, style } => draw_picture(p, key, at, style.as_deref()),
            // It paints its own ground, white if it says nothing else, so that the grid
            // does not show through.
            Placed::Chart(key) => {
                charts.paint(p, key, at);
                Ok(())
            }
            Placed::Shape(shape) => {
                shape.turn.paint(p, at, || {
                    let painted = shape.paint().paint_fill(p, at);
                    shape.paint().paint_outline(p, at, painted);
                    Ok(())
                })?;
                let control = shape.shape.control();
                let covered = self.text.as_ref().map(|text| {
                    let (x, y, w, h) = text.covered;
                    ((at.0 + x, at.1 + y, w, h), text.line)
                });
                if let Some(control) = control {
                    control.paint_ground(p, at, covered);
                }
                if let Some(text) = &self.text {
                    text.paint(p, at)?;
                    if !self.found.is_empty() {
                        text.paint_found(p, at, &self.found, self.mark)?;
                    }
                }
                control.map_or(Ok(()), |control| control.paint(p, at, covered.map(|(covered, _)| covered)))
            }
        }
    }
}

impl PlacedShape {
    /// Its outline, fill, line and shadow in its size.
    fn paint(&self) -> &ShapePaint {
        self.paint.get_or_init(|| {
            let Shape { look, style, common, .. } = &*self.shape;
            let theme = &common.theme;
            let props = match look {
                Look::Drawing(Some(props)) => props,
                Look::Drawing(None) => return ShapePaint::default(),
                Look::Vml(shape, _) => return shape.paint(self.size),
            };
            let scheme = |color: &STSchemeColorVal| scheme_hex(theme, color);
            ShapePaint::of(props, style.as_ref(), theme.format_scheme.as_deref(), self.size, self.turn, &scheme)
        })
    }

    /// What its text has to know of it.
    fn holder(&self) -> Holder {
        Holder { size: self.size, turn: self.turn, room: self.paint().text }
    }

    /// How many letters its text has.
    fn letters(&self) -> usize {
        self.shape.text.as_ref().map_or(0, |text| text.letters)
    }

    /// Its text in its size, if it has one. It is laid out once and kept
    /// ([`MAX_LETTERS_LAID`]). With other fonts the sheet is measured anew, and its shapes
    /// are placed anew with it.
    pub(crate) fn text(self: &Rc<Self>, fonts: &FontCache) -> Option<Rc<LaidText>> {
        let Shape { style, text, common, .. } = &*self.shape;
        let text = text.as_ref()?;
        if let Some(laid) = &*self.text.borrow() {
            return Some(laid.clone());
        }
        let laid = Rc::new(text.lay(style.as_ref(), &common.text_theme, &self.holder(), fonts));
        common.count(self, text.letters);
        *self.text.borrow_mut() = Some(laid.clone());
        Some(laid)
    }

    /// Whether it is the shape `shape` of the file.
    fn is(&self, shape: &Shape) -> bool {
        *self.shape == *shape
    }

    /// Whether its text has `needle`.
    fn has(&self, needle: &str, opts: SearchOpts) -> bool {
        self.shape.text.as_ref().is_some_and(|text| text.has(needle, opts))
    }

    /// The boxes in its text that have `needle` ([`ShapeText::find`]). Those of the last
    /// one asked for are kept, so that a frame does not look for them again.
    fn found(&self, needle: &str, opts: SearchOpts, fonts: &FontCache) -> Rc<[Xywh]> {
        if let Some((_, _, boxes)) = self.found.borrow().as_ref().filter(|(last, last_opts, _)| last == needle && last_opts.same_text(&opts)) {
            return boxes.clone();
        }
        let Shape { style, text, common, .. } = &*self.shape;
        let text = text.as_ref().filter(|text| text.has(needle, opts));
        let boxes = text.map_or(Vec::new(), |text| text.find(style.as_ref(), &common.text_theme, &self.holder(), fonts, (needle, opts)));
        let boxes: Rc<[Xywh]> = boxes.into();
        *self.found.borrow_mut() = Some((needle.to_string(), opts, boxes.clone()));
        boxes
    }
}

// ─── What a search finds ─────────────────────────────────────────────────────

/// A shape whose text has what is looked for.
pub(crate) struct FoundShape {
    pub(crate) shape: Rc<Shape>,
    /// Where it is found on the sheet, px.
    pub(crate) at: (f64, f64),
}

/// A shape that is larger than this has a place of its own for what is found in it, px. The
/// corner of a smaller one is in view together with all of it.
const LARGE: f64 = 300.0;

/// Those of `objects` whose text has `needle`, each once, as a cell is, in their order. A
/// shape is found at its corner, and a [`LARGE`] one at the first word that is found in it,
/// as long as those before have less than [`MAX_LETTERS_IN_VIEW`] letters to lay out.
///
/// Declared: the text in a chart is not looked at. What is hidden is not there.
pub(crate) fn find<'a>(objects: &'a [PageObject], needle: &'a str, opts: SearchOpts, fonts: &'a FontCache) -> impl Iterator<Item = FoundShape> + 'a {
    let mut left = MAX_LETTERS_IN_VIEW;
    objects.iter().filter_map(move |object| {
        let Placed::Shape(shape) = &object.what else { return None };
        if !shape.has(needle, opts) {
            return None;
        }
        let (mut x, mut y, w, h) = object.bounds();
        if w.max(h) > LARGE && shape.letters() <= left {
            left -= shape.letters();
            let first = shape.found(needle, opts, fonts).first().copied();
            if let Some((first, text)) = first.zip(shape.text(fonts)) {
                (x, y, ..) = text.box_of(object.frame, first);
            }
        }
        Some(FoundShape { shape: shape.shape.clone(), at: (x.max(0.0), y.max(0.0)) })
    })
}
