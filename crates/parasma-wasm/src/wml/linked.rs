//! Linked text boxes: one story that runs on from box to box (DrawingML
//! `wps:txbx@id` and `wps:linkedTxbx`, §20.4.2.37, §20.4.2.34; VML
//! `mso-next-textbox`, Part 4 §19.1.2.19, §19.1.2.22).
//!
//! A [`Chain`] is the story and the boxes it runs through, in that order. The
//! load finds the chains ([`link`]) and marks each box's shape with its
//! [`Link`]; the box is then read as holding that ([`text_box_content`]), and
//! laying it out asks the chain for the box's part ([`Link::part`]). The
//! chain breaks the story over all its boxes at once, so every line and table
//! row stands in one of them, once.
//!
//! MEASURED IN WORD: the text a box has no room for goes on in the box linked
//! to it.
//!
//! Declared, not measured:
//! - A box that another follows holds the lines and rows that fit between its
//!   top and bottom margins (`wml::story::position_part`). The last holds all
//!   that is left, and cuts off what it has no room for, as a box with no
//!   links does. No line and no table row is cut between two boxes.
//! - The rules for page breaks do not hold between boxes: a lone first or last
//!   line of a paragraph stays where it falls (widow control, §17.3.1.44, is
//!   about pages), a kept paragraph (§17.3.1.14, §17.3.1.15) may part from the
//!   next, a table's header rows are not drawn again, and a page or column
//!   break in the text does not end a box.
//! - Text goes on at the width of the box it is in. A table keeps the columns
//!   it has in the box it starts in.
//! - Each box sets its own part at its top, middle or bottom, in its own text
//!   colour.
//! - A box that says it fits its text is as tall as written when another
//!   follows it, else all the text would stay in it; the last takes the height
//!   of what is left (`wml::render::fitted_height`), when anything is.
//! - A box that is not drawn, one that is hidden or in hidden text, holds none
//!   of the story, which goes on in the next. One in a table cell that is
//!   merged into the cell above it (§17.4.84) is not drawn either, but the
//!   merges are not known here: it takes its part, and that text is not seen.
//! - The comments a story's text is marked with are those open in it, not
//!   those open where one of its boxes stands.
//! - Boxes in notes and in other text boxes are not linked: one that holds a
//!   story shows it, and one that continues a story draws its frame.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use ooxml_wml::ext::StyleContext;
use ooxml_wml::types::{BlockContent, CTTxbxContent, RunContent};
use ooxml_xml::{RawXmlElement, RawXmlNode};
use wasm_bindgen::JsValue;

use crate::engine::fonts::{FontCache, ThemeFonts};
use crate::engine::geom::Insets;
use crate::engine::raw_xml::{raw_attr, raw_children, xml_local_name};
use crate::engine::vml::next_textbox;
use crate::wml::content_walk::{
    drawn_boxes, for_each_content_mut, paragraph_runs, run_is_hidden, walk_drawn, ContentMut,
};
use crate::wml::drawing::{find_txbx_content_in, BoxContent, ExtractedTextBox, GroupMember, TextBoxFrame};
use crate::wml::linebreak::OPEN_COMMENT_IDS;
use crate::wml::loader::{each_text_once, HdrFtrPart, Section};
use crate::wml::page::PlacedStory;
use crate::wml::render::inner_width;
use crate::wml::story::{position_part, BandEnd, StoryCache, StoryCut};
use crate::wml::vml::{drawn_shape_mut, size_against};

/// A story and the boxes it runs through.
pub(crate) struct Chain {
    story: CTTxbxContent,
    /// The boxes in the order the story takes them; `None` for one that is
    /// not drawn.
    boxes: Vec<Option<Slot>>,
    /// The part of the story each box holds, and the pass it was laid out in
    /// ([`begin_pass`]).
    laid: RefCell<(u64, Rc<Vec<Part>>)>,
}

/// What a box gives its part of a story: the frame that this is laid out in,
/// which lies on its side in one with vertical text (`wml::turned`).
#[derive(Clone, Copy)]
struct Slot {
    size: (f64, f64),
    insets: Insets,
}

impl Slot {
    /// The height between its margins.
    fn room(&self) -> f64 {
        self.size.1 - self.insets.top - self.insets.bottom
    }
}

/// The part of a story that one box holds, from the top of the box's room
/// down, and its height.
#[derive(Clone, Default)]
pub(crate) struct Part {
    pub(crate) placed: PlacedStory,
    pub(crate) height: f64,
}

/// One box of a chain: the chain's number, and the box's place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    chain: u64,
    part: usize,
}

/// The attribute a linked box's shape carries its [`Link`] in, in the document
/// as loaded. No well-formed file has an attribute with a NUL in its name.
const LINK_ATTR: &str = "\0link";

thread_local! {
    /// The chains of the documents that are loaded, by number, lowest first. No
    /// two have had the same one, so a box never finds a chain of another
    /// document.
    static CHAINS: RefCell<Vec<(u64, Weak<Chain>)>> = const { RefCell::new(Vec::new()) };
    static NEXT_CHAIN: Cell<u64> = const { Cell::new(1) };
    static PASS: Cell<u64> = const { Cell::new(1) };
}

/// Lay the chains out afresh from here on: a layout run starts, or a header or
/// footer is laid out for a page, so the fonts or the fields' values can
/// differ from those the boxes' parts were laid out with.
pub(crate) fn begin_pass() {
    PASS.with(|p| p.set(p.get() + 1));
}

/// Lays out the story of a box of a width and insets
/// (`wml::render::box_story`).
pub(crate) type LayStory<'a> =
    &'a dyn Fn(&CTTxbxContent, f64, Insets) -> Result<Option<StoryCache>, JsValue>;

impl Link {
    fn of(shape: &RawXmlElement) -> Option<Self> {
        let mark = shape
            .attributes
            .iter()
            .find(|(name, _)| name == LINK_ATTR)?;
        let (chain, part) = mark.1.split_once(' ')?;
        Some(Link {
            chain: chain.parse().ok()?,
            part: part.parse().ok()?,
        })
    }

    fn mark(self, shape: &mut RawXmlElement) {
        shape.attributes.push((
            LINK_ATTR.to_owned(),
            format!("{} {}", self.chain, self.part),
        ));
    }

    fn chain(self) -> Option<Rc<Chain>> {
        CHAINS.with(|c| {
            let chains = c.borrow();
            let at = chains.binary_search_by_key(&self.chain, |(number, _)| *number);
            chains[at.ok()?].1.upgrade()
        })
    }

    /// The chain's whole story, for the first of its boxes that is drawn.
    pub(crate) fn story(self) -> Option<CTTxbxContent> {
        let chain = self.chain()?;
        let first = chain.boxes.iter().position(Option::is_some);
        (first == Some(self.part)).then(|| chain.story.clone())
    }

    /// Whether the story ends in this box at the latest.
    pub(crate) fn is_last(self) -> bool {
        self.chain()
            .is_some_and(|c| c.boxes.iter().rposition(Option::is_some) == Some(self.part))
    }

    /// The part of the story the box holds, `None` where none of it is left
    /// for it.
    pub(crate) fn part(
        self,
        font_cache: &FontCache,
        lay: LayStory,
    ) -> Result<Option<Part>, JsValue> {
        let Some(chain) = self.chain() else {
            return Ok(None);
        };
        let pass = PASS.with(Cell::get);
        if chain.laid.borrow().0 != pass {
            let open = OPEN_COMMENT_IDS.with(RefCell::take);
            let parts = chain.break_over(font_cache, lay);
            OPEN_COMMENT_IDS.with(|c| c.replace(open));
            chain.laid.replace((pass, Rc::new(parts?)));
        }
        let parts = chain.laid.borrow().1.clone();
        Ok(parts
            .get(self.part)
            .filter(|p| !p.placed.is_empty())
            .cloned())
    }
}

impl Chain {
    /// Break the story over the boxes: the part each holds. It is laid out
    /// again for each box that is not as wide between its margins as the one
    /// before, and goes on there from where that one was full.
    fn break_over(&self, font_cache: &FontCache, lay: LayStory) -> Result<Vec<Part>, JsValue> {
        let mut parts = vec![Part::default(); self.boxes.len()];
        let mut boxes = self
            .boxes
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| Some((i, (*slot)?)))
            .peekable();
        let mut cut = StoryCut::default();
        let mut laid: Option<(f64, StoryCache)> = None;
        while let Some((i, slot)) = boxes.next() {
            let width = inner_width(slot.size.0, slot.insets);
            let story = match laid.take() {
                Some((as_wide, story)) if as_wide == width => story,
                before => {
                    let Some(mut story) = lay(&self.story, slot.size.0, slot.insets)? else {
                        break;
                    };
                    if let Some((_, before)) = before {
                        story.carry_on(before, &cut, width, font_cache);
                    }
                    story
                }
            };
            let end = boxes.peek().is_some().then(|| BandEnd {
                bottom: slot.room(),
                clip: slot.size.1 - slot.insets.top,
                roomiest: self.boxes[i + 1..]
                    .iter()
                    .flatten()
                    .all(|later| later.room() <= slot.room()),
            });
            let part = position_part(
                &story,
                &cut,
                end,
                0.0,
                slot.size.0,
                slot.insets.left,
                slot.insets.right,
                None,
            );
            parts[i] = Part {
                placed: part.placed,
                height: part.bottom,
            };
            let Some(next) = part.cut else { break };
            cut = next;
            laid = Some((width, story));
        }
        Ok(parts)
    }
}

/// What the text box of `shape` holds, its story in `holder`: a part of a
/// linked story, or the story it has to itself.
pub(crate) fn text_box_content(
    shape: &RawXmlElement,
    holder: &RawXmlElement,
) -> Option<BoxContent> {
    match Link::of(shape) {
        Some(link) => Some(BoxContent::Linked(link)),
        None => find_txbx_content_in(holder).map(BoxContent::Story),
    }
}

// ─── Finding the chains ──────────────────────────────────────────────────────

/// What a shape says of the linked story it is in.
enum Says {
    /// `wps:txbx` (§20.4.2.37): it holds the story `id`, 0 when it names none.
    Holds { id: i64 },
    /// `wps:linkedTxbx` (§20.4.2.34): it is number `seq` of the boxes that
    /// continue the story `id`.
    Continues { id: i64, seq: i64 },
    /// A legacy shape with a `v:textbox`: its `id`, the shape its text goes on
    /// in, and whether it has text of its own.
    Legacy {
        id: Option<String>,
        next: Option<String>,
        has_text: bool,
    },
    /// Nothing: it has no text box.
    Nothing,
}

impl Says {
    fn read(shape: &RawXmlElement) -> Self {
        let number = |e: &RawXmlElement, name| {
            raw_attr(e, name)
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0)
        };
        if xml_local_name(&shape.name) == "wsp" {
            if let Some(txbx) = raw_children(shape, "txbx").next() {
                return Says::Holds {
                    id: number(txbx, "id"),
                };
            }
            return match raw_children(shape, "linkedTxbx").next() {
                Some(linked) => Says::Continues {
                    id: number(linked, "id"),
                    seq: number(linked, "seq"),
                },
                None => Says::Nothing,
            };
        }
        let Some(textbox) = raw_children(shape, "textbox").next() else {
            return Says::Nothing;
        };
        Says::Legacy {
            id: raw_attr(shape, "id").map(str::to_owned),
            next: next_textbox(shape),
            has_text: raw_children(textbox, "txbxContent").any(has_text),
        }
    }
}

/// Whether a story has a run or a table in it.
fn has_text(story: &RawXmlElement) -> bool {
    story.children.iter().any(|c| match c {
        RawXmlNode::Element(e) => matches!(xml_local_name(&e.name), "r" | "tbl") || has_text(e),
        _ => false,
    })
}

/// The chains among the shapes `says` is about, in document order: the shapes
/// of each, by their place there, in the order the story takes them. A box
/// alone is no chain.
///
/// A DrawingML story takes the box that holds it, wherever that stands, then
/// those that continue it by their `seq`. A legacy one goes from the box that
/// has the text to the one it names, and on from there.
///
/// Declared: a story keeps its text whatever its links say, and a box is in
/// one chain at most.
/// - Boxes with the same `seq` follow in document order, and a number left out
///   is passed over. The first box that holds a story `id` is the one that is
///   continued; another with that `id` shows its own text. A box that
///   continues a story no box holds is empty.
/// - A legacy chain ends at a box that names itself (as Word writes for one
///   that has no link), a box it has been through, a shape that is not there
///   or has no text box, and a box with text of its own.
fn chains(says: &[Says]) -> Vec<Vec<usize>> {
    let mut found = Vec::new();
    // The boxes that continue a story, by its id and their number in it.
    let mut continued: Vec<(i64, i64, usize)> = Vec::new();
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    for (i, say) in says.iter().enumerate() {
        match say {
            Says::Continues { id, seq } => {
                let at = continued.partition_point(|&(i, s, _)| (i, s) <= (*id, *seq));
                continued.insert(at, (*id, *seq, i));
            }
            Says::Legacy { id: Some(id), .. } => {
                by_id.entry(id).or_insert(i);
            }
            _ => {}
        }
    }
    let mut taken = vec![false; says.len()];
    for (i, say) in says.iter().enumerate() {
        let mut chain = vec![i];
        match say {
            Says::Holds { id } => {
                let from = continued.partition_point(|(story, ..)| story < id);
                let rest = continued[from..]
                    .iter()
                    .take_while(|(story, ..)| story == id);
                chain.extend(
                    rest.map(|&(.., i)| i)
                        .filter(|&i| !std::mem::replace(&mut taken[i], true)),
                );
            }
            Says::Legacy {
                next,
                has_text: true,
                ..
            } => {
                let mut next = next;
                while let Some(&i) = next.as_deref().and_then(|id| by_id.get(id)) {
                    let Says::Legacy {
                        next: after,
                        has_text: false,
                        ..
                    } = &says[i]
                    else {
                        break;
                    };
                    if std::mem::replace(&mut taken[i], true) {
                        break;
                    }
                    chain.push(i);
                    next = after;
                }
            }
            _ => {}
        }
        if chain.len() > 1 {
            found.push(chain);
        }
    }
    found
}

/// Call `f` on every shape of `blocks` that can hold a text box, in document
/// order: the Word shapes (`wps:wsp`) of its drawings, those in groups and
/// canvases among them, and the shape each legacy drawing draws. None inside
/// a text box.
fn for_each_shape(blocks: &mut [BlockContent], f: &mut dyn FnMut(&mut RawXmlElement)) {
    fn word_shapes(e: &mut RawXmlElement, f: &mut dyn FnMut(&mut RawXmlElement)) {
        if xml_local_name(&e.name) == "wsp" {
            return f(e);
        }
        for child in &mut e.children {
            if let RawXmlNode::Element(child) = child {
                word_shapes(child, f);
            }
        }
    }
    for_each_content_mut(blocks, &mut |content| {
        let ContentMut::Run(run) = content else {
            return;
        };
        for rc in &mut run.run_content {
            if let RunContent::Drawing(drawing) = rc {
                for child in &mut drawing.extra_children {
                    if let RawXmlNode::Element(e) = &mut child.node {
                        word_shapes(e, f);
                    }
                }
            } else if let Some(shape) = drawn_shape_mut(rc) {
                f(shape);
            }
        }
    });
}

/// The most XML of headers and footers with linked text boxes that the sections
/// have copies of. A copy takes some thirty times its XML in memory. A hundred
/// sections with 80 KB each stay under it; those after it share one copy.
const MAX_LINKED_BYTES: usize = 8 * 1024 * 1024;

/// Whether a text box in `blocks`, one text, goes on in another one of it.
pub(crate) fn has_links(blocks: &mut [BlockContent]) -> bool {
    let mut says = Vec::new();
    for_each_shape(blocks, &mut |shape| says.push(Says::read(shape)));
    !chains(&says).is_empty()
}

/// Find the linked text boxes of a document's `sections`, mark each one's
/// shape with its [`Link`], and return their chains, which last as long as
/// the caller keeps them.
///
/// The body is one text, whatever its sections. Each header and footer is one
/// of its own, and one a section takes over from the section before (§17.10.5)
/// is another: its boxes can be sized by that section's page. Past
/// [`MAX_LINKED_BYTES`] it is the same one.
pub(crate) fn link(
    sections: &mut [Section],
    theme: &ThemeFonts,
    styles: &StyleContext,
) -> Vec<Rc<Chain>> {
    let mut drafts = Vec::new();
    link_text(
        sections
            .iter_mut()
            .map(|s| s.blocks.as_mut_slice())
            .collect(),
        &mut drafts,
    );
    let mut linked_bytes = 0;
    let mut last: HashMap<*const HdrFtrPart, Rc<HdrFtrPart>> = HashMap::new();
    for part in sections.iter_mut().flat_map(|s| &mut s.hdr_ftr.slots).flatten() {
        let Some(bytes) = part.linked_bytes else { continue };
        let read = Rc::as_ptr(part);
        linked_bytes += bytes;
        if let Some(linked) = last.get(&read).filter(|_| linked_bytes > MAX_LINKED_BYTES) {
            *part = linked.clone();
            continue;
        }
        link_text(vec![&mut Rc::make_mut(part).blocks], &mut drafts);
        last.insert(read, part.clone());
    }
    if drafts.is_empty() {
        return Vec::new();
    }
    each_text_once(sections, |section, blocks| {
        let _page_sizes = size_against(&section.geometry);
        fill_slots(blocks, theme, styles, &mut drafts);
    });
    CHAINS.with(|c| {
        let mut chains = c.borrow_mut();
        chains.retain(|(_, chain)| chain.strong_count() > 0);
        let finished = drafts.into_iter().map(|(number, chain)| {
            let chain = Rc::new(chain);
            chains.push((number, Rc::downgrade(&chain)));
            chain
        });
        finished.collect()
    })
}

/// Chains that are being put together, by number, lowest first.
type Drafts = Vec<(u64, Chain)>;

/// The chain among `drafts` that `link` is of.
fn draft(drafts: &mut Drafts, link: Link) -> Option<&mut Chain> {
    let at = drafts.binary_search_by_key(&link.chain, |(number, _)| *number);
    Some(&mut drafts[at.ok()?].1)
}

/// Link the boxes of one text, which stands in `parts`, into `drafts`, with
/// none of them measured.
fn link_text(mut parts: Vec<&mut [BlockContent]>, drafts: &mut Drafts) {
    let mut says = Vec::new();
    for blocks in &mut parts {
        for_each_shape(blocks, &mut |shape| says.push(Says::read(shape)));
    }
    let found = chains(&says);
    if found.is_empty() {
        return;
    }
    let mut links = vec![None; says.len()];
    for boxes in found {
        let chain = NEXT_CHAIN.with(|n| n.replace(n.get() + 1));
        let draft = Chain {
            story: CTTxbxContent::default(),
            boxes: vec![None; boxes.len()],
            laid: RefCell::default(),
        };
        drafts.push((chain, draft));
        for (part, i) in boxes.into_iter().enumerate() {
            links[i] = Some(Link { chain, part });
        }
    }
    let mut i = 0;
    for blocks in &mut parts {
        for_each_shape(blocks, &mut |shape| {
            if let Some(link) = links[i] {
                if link.part == 0 {
                    if let (Some(draft), Some(story)) =
                        (draft(drafts, link), find_txbx_content_in(shape))
                    {
                        draft.story = story;
                    }
                }
                give_story(shape);
                link.mark(shape);
            }
            i += 1;
        });
    }
}

/// Give a legacy shape's `v:textbox` an empty story when it has none, as Word
/// writes a box that continues one: the reader takes such a shape for no text
/// box ([`VmlKind::TextBox`](crate::engine::vml::VmlKind)).
fn give_story(shape: &mut RawXmlElement) {
    for child in &mut shape.children {
        if let RawXmlNode::Element(e) = child {
            if xml_local_name(&e.name) == "textbox"
                && raw_children(e, "txbxContent").next().is_none()
            {
                e.children
                    .push(RawXmlNode::Element(RawXmlElement::new("w:txbxContent")));
            }
        }
    }
}

/// Measure the boxes of `drafts` that `blocks` draw, each read as its layout
/// reads it.
fn fill_slots(
    blocks: &[BlockContent],
    theme: &ThemeFonts,
    styles: &StyleContext,
    drafts: &mut Drafts,
) {
    let mut fill = |content: &Option<BoxContent>, size: (f64, f64), frame: &TextBoxFrame| {
        if let Some(BoxContent::Linked(link)) = content {
            if let Some(slot) = draft(drafts, *link).and_then(|c| c.boxes.get_mut(link.part)) {
                *slot = Some(Slot { size: frame.flow.frame_size(size), insets: frame.insets });
            }
        }
    };
    walk_drawn(blocks, theme, styles, &mut |p, table_rprs| {
        for run in paragraph_runs(p)
            .into_iter()
            .filter(|run| !run_is_hidden(run, p, table_rprs, styles))
        {
            for ExtractedTextBox {
                content,
                size,
                frame,
            } in drawn_boxes(run, theme)
            {
                fill(&content, size, &frame);
                let Some(BoxContent::Group(members)) = content else {
                    continue;
                };
                for member in members {
                    if let GroupMember::Shape {
                        at: (_, _, width, height),
                        frame,
                        content,
                    } = member
                    {
                        fill(&content, (width, height), &frame);
                    }
                }
            }
        }
    });
}
