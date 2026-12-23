//! The notes on a page (§17.11): which stand there, where, and where the text
//! above them ends.
//!
//! [`NoteArea`] gathers the notes that the text placed on a page refers to, line
//! by line, so a note stands on the page of its line. [`NoteBook`] lays each of
//! them out as a story (`wml::story`) and stacks them under the document's own
//! separator note (§17.18.33), as neighbours in the text would stand: of the
//! spaces between two of them the larger one counts, and that below the last
//! one does not. [`Foot`] says whether a line has room above them. The page loop
//! asks these three and knows no rule about notes itself.
//!
//! MEASURED IN WORD, by page counts: a line goes on to the next page where the
//! notes it refers to have no room under it, and what widow control or a heading
//! above keeps with it goes too. In compatibility mode 15 the last line above
//! notes needs its whole height, its line spacing included; in modes 12 and 14
//! that hangs over into the notes, as it does into the margin (`LineHeight`).
//! Notes right under the text (§17.18.34 `beneathText`) take the same room as
//! at the foot of the page.
//!
//! Declared:
//! - a note taller than what its line leaves of a page is not cut, and stands
//!   over the text;
//! - an endnote stands with the footnotes of the page that refers to it, below
//!   them, and not after the text (§17.11.22);
//! - in a section of several columns the notes stand across the foot of the
//!   page, and its text makes no room for them;
//! - a floating object is not moved for the notes;
//! - a reference in a text box, a header or a footer brings no note;
//! - each note counts its lists afresh ([`layout_story`]), and a picture or text
//!   box floating in one is not drawn, nor is any picture (a note part's
//!   pictures are not read).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use ooxml_wml::types::{
    BlockContent, CTEmpty, CTSpacing, FootnoteEndnote, Paragraph, ParagraphContent, ParagraphProperties, Run,
    RunContent, STFtnEdn, STLineSpacingRule,
};

use crate::engine::fonts::FontCache;
use crate::wml::linebreak::{Item, OPEN_COMMENT_IDS};
use crate::wml::loader::Section;
use crate::wml::notes::{mark_on_page, within_note, NoteKind, NoteRef};
use crate::wml::page::{BlockCache, PageLayout, PagedLine, PlacedStory};
use crate::wml::paragraph::{LineHeight, ParagraphCache, ParagraphLayout};
use crate::wml::story::{layout_story, position_story, StoryCache};
use crate::wml::table::MergedBox;
use crate::{legacy_layout, WmlRenderer};

/// The page a note is set on: its width, and its margins, px.
#[derive(Clone, Copy, Default)]
struct Band {
    page: f64,
    left: f64,
    right: f64,
}

impl Band {
    fn width(self) -> f64 {
        self.page - self.left - self.right
    }
}

/// A note on a page.
#[derive(Clone)]
struct Note {
    of: NoteRef,
    /// The mark its reference has on the page, which its own one repeats.
    mark: Option<String>,
    band: Band,
}

/// The notes on the page that is being filled.
#[derive(Clone, Default)]
pub(crate) struct NoteArea {
    /// The page of the section being laid out.
    band: Band,
    /// Whether that section has one column, whose text makes room for notes.
    one_column: bool,
    /// Whether its notes stand right under its text.
    beneath_text: bool,
    /// What the page's text refers to, in its order.
    refs: Vec<NoteRef>,
    notes: Vec<Note>,
    /// The height that text leaves the notes, their separator with them.
    height: f64,
}

/// Where the text of a page has to end: at `room`, or above its notes.
#[derive(Clone, Copy)]
pub(crate) struct Foot<'a> {
    pub(crate) notes: &'a NoteArea,
    pub(crate) book: &'a NoteBook<'a>,
    pub(crate) room: f64,
}

impl Foot<'_> {
    /// Whether `lines` set at `y` run over it, or the notes that they refer to
    /// have no room under them. `refs` has those of each line, or nothing where
    /// none refers to any.
    pub(crate) fn is_overrun(self, lines: LineHeight, y: f64, refs: &[Vec<NoteRef>]) -> bool {
        let new = self.notes.height_of(self.book, refs);
        let lines = if self.notes.height + new > 0.0 && !legacy_layout() { LineHeight::whole(lines.advance) } else { lines };
        lines.overflows(y, self.notes.room(self.room) - new)
    }
}

impl NoteArea {
    /// The text from here on is that of `section`.
    pub(crate) fn enter(&mut self, book: &NoteBook, section: &Section) {
        let geo = &section.geometry;
        self.band = Band { page: geo.width_px, left: geo.margin_left_px, right: geo.margin_right_px };
        self.one_column = geo.columns.len() == 1;
        self.beneath_text = self.one_column && section.notes.beneath_text;
        self.make_room(book);
    }

    /// Whether no note stands on the page.
    pub(crate) fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// The area of a page in the same section with no note on it.
    pub(crate) fn fresh(&self) -> Self {
        Self { refs: Vec::new(), notes: Vec::new(), height: 0.0, ..self.clone() }
    }

    /// What the notes leave of `room`, the height of the page's text.
    pub(crate) fn room(&self, room: f64) -> f64 {
        room - self.height
    }

    /// Where text ends on the page, whose height it has is `room`.
    pub(crate) fn foot<'a>(&'a self, book: &'a NoteBook, room: f64) -> Foot<'a> {
        Foot { notes: self, book, room }
    }

    /// How much more height the notes need with those of `refs`.
    pub(crate) fn height_of(&self, book: &NoteBook, refs: &[Vec<NoteRef>]) -> f64 {
        if !self.one_column || refs.iter().all(Vec::is_empty) {
            return 0.0;
        }
        let mut with = self.clone();
        with.take(book, &refs.concat());
        with.height - self.height
    }

    fn make_room(&mut self, book: &NoteBook) {
        if self.one_column {
            self.height = book.stack(&self.notes).1;
        }
    }

    /// Text that refers to `refs` is placed on the page.
    pub(crate) fn take(&mut self, book: &NoteBook, refs: &[NoteRef]) {
        let before = self.notes.len();
        for &of in refs {
            if self.refs.contains(&of) {
                continue;
            }
            self.refs.push(of);
            if book.content(of).is_some() {
                let mark = mark_on_page(of.0, of.1, &self.ids(of.0));
                self.notes.push(Note { of, mark, band: self.band });
            }
        }
        if self.notes.len() > before {
            self.notes.sort_by_key(|note| note.of.0 == NoteKind::End);
            self.make_room(book);
        }
    }

    /// [`take`](Self::take) what merged cells of a table draw, which `boxes`
    /// hold, where the page ends between two of its rows.
    pub(crate) fn take_boxes<'t>(&mut self, book: &NoteBook, boxes: Vec<MergedBox<'t>>) -> Vec<MergedBox<'t>> {
        if !book.is_empty() {
            self.take(book, &refs_on(boxes.iter().flat_map(|merged| &merged.lines)));
        }
        boxes
    }

    /// The notes of `kind` the page's text refers to.
    fn ids(&self, kind: NoteKind) -> Vec<i64> {
        self.refs.iter().filter(|of| of.0 == kind).map(|of| of.1).collect()
    }

    /// The text of `page` is all placed and ends at `text_bottom`: put its notes
    /// there, the last one ending at `foot`, and start the next page.
    pub(crate) fn finish(&mut self, book: &NoteBook, page: &mut PageLayout, text_bottom: f64, foot: f64) {
        (page.footnote_ids, page.endnote_ids) = (self.ids(NoteKind::Foot), self.ids(NoteKind::End));
        let (mut placed, height) = book.stack(&self.notes);
        let top = foot - height;
        placed.shift_down(if self.beneath_text { top.min(text_bottom) } else { top });
        page.notes = placed;
        *self = self.fresh();
    }
}

/// What a story the book has laid out depends on: the note, or `None` for the
/// separator of a document that has none, the mark it repeats, and its width.
type StoryKey = (Option<NoteRef>, Option<String>, u64);

/// The notes of a document, laid out as its pages need them.
pub(crate) struct NoteBook<'a> {
    doc: &'a WmlRenderer,
    fonts: &'a FontCache,
    /// The separator of a document whose settings list none.
    plain_separator: [BlockContent; 1],
    laid_out: RefCell<HashMap<StoryKey, Rc<StoryCache>>>,
}

impl<'a> NoteBook<'a> {
    pub(crate) fn new(doc: &'a WmlRenderer, fonts: &'a FontCache) -> Self {
        // Its own of the same type is not read then (§17.11.9), and Word sets a
        // line of the default text with the mark alone, single spaced (inferred
        // from page counts of documents with lines spaced otherwise).
        let single = CTSpacing {
            before: Some("0".into()),
            after: Some("0".into()),
            line: Some("240".into()),
            line_rule: Some(STLineSpacingRule::Auto),
            ..Default::default()
        };
        let run = Run { run_content: vec![RunContent::Separator(Box::new(CTEmpty))], ..Default::default() };
        let paragraph = Paragraph {
            p_pr: Some(Box::new(ParagraphProperties { spacing: Some(Box::new(single)), ..Default::default() })),
            paragraph_content: vec![ParagraphContent::R(Box::new(run))],
            ..Default::default()
        };
        Self { doc, fonts, plain_separator: [BlockContent::P(Box::new(paragraph))], laid_out: RefCell::default() }
    }

    /// Whether the document has no note.
    pub(crate) fn is_empty(&self) -> bool {
        self.doc.footnotes.is_empty() && self.doc.endnotes.is_empty()
    }

    fn entries(&self, kind: NoteKind) -> &'a HashMap<i64, FootnoteEndnote> {
        match kind {
            NoteKind::Foot => &self.doc.footnotes,
            NoteKind::End => &self.doc.endnotes,
        }
    }

    /// What the note a reference names holds. A separator or a continuation
    /// notice is not one that a reference can name (§17.18.33).
    fn content(&self, (kind, id): NoteRef) -> Option<&'a [BlockContent]> {
        let note = self.entries(kind).get(&id)?;
        note.r#type.is_none_or(|t| t == STFtnEdn::Normal).then_some(note.block_content.as_slice())
    }

    /// The story of the notes' separator, for notes like `below`.
    fn separator(&self, below: &Note) -> Option<Rc<StoryCache>> {
        let kind = below.of.0;
        let separators = self.entries(kind).values().filter(|n| n.r#type == Some(STFtnEdn::Separator));
        let (key, content) = match separators.min_by_key(|n| n.id) {
            Some(note) => (Some((kind, note.id)), note.block_content.as_slice()),
            None => (None, self.plain_separator.as_slice()),
        };
        self.story((key, None, below.band.width().to_bits()), kind, content)
    }

    /// The story of `content`, laid out the first time `key` asks for it.
    /// `None` if it cannot be, which nothing in it can cause.
    fn story(&self, key: StoryKey, kind: NoteKind, content: &[BlockContent]) -> Option<Rc<StoryCache>> {
        if let Some(story) = self.laid_out.borrow().get(&key) {
            return Some(story.clone());
        }
        // The comments open in the text around a reference do not reach into
        // its note.
        let open = OPEN_COMMENT_IDS.with(RefCell::take);
        let story = within_note(kind, key.1.clone(), || layout_story(
            content, self.fonts, f64::from_bits(key.2), &self.doc.style_ctx, self.doc.default_ppr.as_ref(),
            self.doc.default_tab_stop_px, &self.doc.theme_fonts, &self.doc.numbering_levels, None,
        ));
        OPEN_COMMENT_IDS.with(|c| c.replace(open));
        let story = Rc::new(story.ok()?);
        self.laid_out.borrow_mut().insert(key, story.clone());
        Some(story)
    }

    /// `notes` under their separator, from 0 down, and how far down they reach.
    fn stack(&self, notes: &[Note]) -> (PlacedStory, f64) {
        let mut placed = PlacedStory::default();
        let mut bottom = 0.0;
        let mut above: Option<Rc<StoryCache>> = None;
        let separator = notes.first().and_then(|first| Some((self.separator(first)?, first.band)));
        let stories = notes.iter().filter_map(|note| {
            let key = (Some(note.of), note.mark.clone(), note.band.width().to_bits());
            Some((self.story(key, note.of.0, self.content(note.of)?)?, note.band))
        });
        for (story, band) in separator.into_iter().chain(stories) {
            let gap = |prev: Option<&ParagraphLayout>| story.blocks.first().map_or(0.0, |b| b.gap_above(prev).total);
            let last = above.as_ref().and_then(|above| BlockCache::paragraph_before(&above.blocks, above.blocks.len()));
            let top = bottom + (gap(last) - gap(None));
            let mut part = position_story(&story, top, band.page, band.left, band.right, None);
            placed.lines.append(&mut part.lines);
            placed.rows.append(&mut part.rows);
            bottom = top + story.total_height;
            above = Some(story);
        }
        (placed, bottom)
    }
}

/// The notes that `items` refer to, in their order.
fn refs_in<'i>(items: impl Iterator<Item = &'i Item>) -> Vec<NoteRef> {
    let mut refs: Vec<(u32, NoteRef)> = items.filter_map(|item| Some((item.line_order, item.note()?))).collect();
    refs.sort_by_key(|&(order, _)| order);
    refs.into_iter().map(|(_, note)| note).collect()
}

/// The notes that `lines` of a table refer to, in the order of their text. A
/// reference that no item writes a mark for does not count there.
pub(crate) fn refs_on<'l>(lines: impl Iterator<Item = &'l PagedLine>) -> Vec<NoteRef> {
    lines.flat_map(|line| refs_in(line.segments.iter().flat_map(|s| &s.items))).collect()
}

impl ParagraphCache {
    /// The notes each of its `lines` refers to, or nothing where the paragraph
    /// refers to none.
    pub(crate) fn refs_of(&self, lines: Range<usize>) -> Vec<Vec<NoteRef>> {
        if self.refers_to_none() {
            return Vec::new();
        }
        lines.map(|i| self.refs_on(self.lines[i].items.iter(), i == 0)).collect()
    }

    fn refers_to_none(&self) -> bool {
        self.footnote_ids.is_empty() && self.endnote_ids.is_empty()
    }

    /// The notes a line of the paragraph refers to, which holds `items`. Those
    /// that no item writes a mark for count for its `first` line: one with a
    /// mark of its own and no text after it, and those of a text frame that
    /// hangs on the paragraph.
    pub(crate) fn refs_on<'i>(&self, items: impl Iterator<Item = &'i Item>, first: bool) -> Vec<NoteRef> {
        if self.refers_to_none() {
            return Vec::new();
        }
        let foot = self.footnote_ids.iter().map(|&id| (NoteKind::Foot, id));
        let all = foot.chain(self.endnote_ids.iter().map(|&id| (NoteKind::End, id)));
        let loose = all.filter(|note| first && !self.logical().any(|item| item.note() == Some(*note)));
        loose.chain(refs_in(items)).collect()
    }
}
