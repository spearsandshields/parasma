//! The notes on a page (§17.11): which stand there, and where.
//!
//! [`NoteArea`] gathers the notes that the text placed on a page refers to, line
//! by line, so a note stands on the page of its line. [`NoteBook`] lays each of
//! them out as a story (`wml::story`) and stacks them under the document's own
//! separator note (§17.18.33), as neighbours in the text would stand: of the
//! spaces between two of them the larger one counts, and that below the last
//! one does not (measured in Word). The page loop asks these two and knows no
//! rule about notes itself.
//!
//! Declared:
//! - the text makes no room for the notes of its page yet, so its last lines can
//!   run under them;
//! - an endnote stands with the footnotes of the page that refers to it, below
//!   them, and not after the text (§17.11.22);
//! - in a section of several columns the notes stand across the page;
//! - a reference in a text box, a header or a footer brings no note;
//! - each note counts its lists afresh ([`layout_story`]), and a picture or text
//!   box floating in one is not drawn, nor is any picture (a note part's
//!   pictures are not read).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ooxml_wml::types::{BlockContent, CTEmpty, FootnoteEndnote, Paragraph, ParagraphContent, Run, RunContent, STFtnEdn};

use crate::engine::fonts::FontCache;
use crate::wml::linebreak::{Item, OPEN_COMMENT_IDS};
use crate::wml::notes::{mark_on_page, within_note, NoteKind, NoteRef};
use crate::wml::page::{BlockCache, PageLayout, PagedLine, PlacedStory};
use crate::wml::paragraph::{ParagraphCache, ParagraphLayout};
use crate::wml::section::PageGeometry;
use crate::wml::story::{layout_story, position_story, StoryCache};
use crate::wml::table::MergedBox;
use crate::WmlRenderer;

/// The page a note is set on: its width, and its margins, px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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
    /// What the page's text refers to, in its order.
    refs: Vec<NoteRef>,
    notes: Vec<Note>,
}

impl NoteArea {
    /// Set the notes from here on in the margins of `geo`.
    pub(crate) fn enter(&mut self, geo: &PageGeometry) {
        self.band = Band { page: geo.width_px, left: geo.margin_left_px, right: geo.margin_right_px };
    }

    /// Whether no note stands on the page.
    pub(crate) fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// Text that refers to `refs` is placed on the page.
    pub(crate) fn take(&mut self, book: &NoteBook, refs: &[NoteRef]) {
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
    }

    /// [`take`](Self::take) what `lines` of a table refer to. A line that
    /// refers to a note with a mark of its own, and has no text, does not count.
    pub(crate) fn take_lines(&mut self, book: &NoteBook, lines: &[PagedLine]) {
        if !book.is_empty() {
            self.take(book, &refs_on(lines));
        }
    }

    /// The same for what merged cells of a table draw, which `boxes` hold.
    pub(crate) fn take_boxes<'t>(&mut self, book: &NoteBook, boxes: Vec<MergedBox<'t>>) -> Vec<MergedBox<'t>> {
        boxes.iter().for_each(|merged| self.take_lines(book, &merged.lines));
        boxes
    }

    /// The notes of `kind` the page's text refers to.
    fn ids(&self, kind: NoteKind) -> Vec<i64> {
        self.refs.iter().filter(|of| of.0 == kind).map(|of| of.1).collect()
    }

    /// The text of `page` is all placed: put its notes there, the last one
    /// ending at `foot`, and start the next page.
    pub(crate) fn finish(&mut self, book: &NoteBook, page: &mut PageLayout, foot: f64) {
        (page.footnote_ids, page.endnote_ids) = (self.ids(NoteKind::Foot), self.ids(NoteKind::End));
        self.refs.clear();
        let mut notes = std::mem::take(&mut self.notes);
        notes.sort_by_key(|note| note.of.0 == NoteKind::End);
        let (mut placed, height) = book.stack(&notes);
        placed.shift_down(foot - height);
        page.notes = placed;
    }
}

/// What a story the book has laid out depends on: the note, or `None` for the
/// separator of a document that has none, the mark it repeats, and its width.
type StoryKey = (Option<NoteRef>, Option<String>, u64);

/// The notes of a document, laid out as its pages need them.
pub(crate) struct NoteBook<'a> {
    doc: &'a WmlRenderer,
    fonts: &'a FontCache,
    /// What separates notes from the text above them where the document says
    /// nothing: a paragraph with the mark alone.
    plain_separator: [BlockContent; 1],
    laid_out: RefCell<HashMap<StoryKey, Rc<StoryCache>>>,
}

impl<'a> NoteBook<'a> {
    pub(crate) fn new(doc: &'a WmlRenderer, fonts: &'a FontCache) -> Self {
        let run = Run { run_content: vec![RunContent::Separator(Box::new(CTEmpty))], ..Default::default() };
        let paragraph = Paragraph { paragraph_content: vec![ParagraphContent::R(Box::new(run))], ..Default::default() };
        Self { doc, fonts, plain_separator: [BlockContent::P(Box::new(paragraph))], laid_out: RefCell::default() }
    }

    /// Whether the document has no note.
    fn is_empty(&self) -> bool {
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

/// The notes that placed `lines` refer to, in the order of their text.
fn refs_on(lines: &[PagedLine]) -> Vec<NoteRef> {
    lines.iter().flat_map(|line| refs_in(line.segments.iter().flat_map(|s| &s.items))).collect()
}

impl ParagraphCache {
    /// The notes a line of the paragraph refers to, which holds `items`. Those
    /// that no item writes a mark for count for its `first` line: one with a
    /// mark of its own and no text after it, and those of a text frame that
    /// hangs on the paragraph.
    pub(crate) fn refs_on<'i>(&self, items: impl Iterator<Item = &'i Item>, first: bool) -> Vec<NoteRef> {
        let foot = self.footnote_ids.iter().map(|&id| (NoteKind::Foot, id));
        let all = || foot.clone().chain(self.endnote_ids.iter().map(|&id| (NoteKind::End, id)));
        if all().next().is_none() {
            return Vec::new();
        }
        let loose = all().filter(|note| first && !self.logical().any(|item| item.note() == Some(*note)));
        loose.chain(refs_in(items)).collect()
    }
}
