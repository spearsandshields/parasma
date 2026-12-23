//! The notes on a page (§17.11): which stand there, where, and where the text
//! above them ends.
//!
//! [`NoteArea`] gathers the notes that the text placed on a page refers to, line
//! by line, so a note stands on the page of its line. [`NoteBook`] lays each of
//! them out as a story (`wml::story`) and stacks them under the document's own
//! separator note (§17.18.33), as neighbours in the text would stand: of the
//! spaces between two of them the larger one counts, and that below the last
//! one does not. What of them has no room is cut, and goes on at the top of the
//! next page's notes. [`Foot`] says whether a line has room above them. The page
//! loop asks these three and knows no rule about notes itself.
//!
//! MEASURED IN WORD, by page counts. A line goes on to the next page where its
//! notes have too little room under it, and what widow control or a heading above
//! keeps with it goes too; notes right under the text (§17.18.34 `beneathText`)
//! take the same room as at the foot of the page (all three measured in
//! compatibility mode 15 and taken to hold before it). A page can be all note.
//! The rest is two layouts:
//!
//! | | mode 15 | modes 12 and 14 |
//! |---|---|---|
//! | A line stays | with room for the whole of its notes | with room for the first line of its first new note |
//! | A note is cut | only under a line at the top of a page | under any line |
//! | Line spacing of the last line | needs room above the notes | hangs over into them, as into the margin (`LineHeight`) |
//! | Over the rest of a note | the separator's room | the continuation separator's room |
//! | A page break above a rest | the rest is finished first, on pages without text | text goes on beside the rest |
//!
//! Inferred from these:
//! - a page with the rest of a note and no room for what comes next is all note;
//! - a section on a new page is a page break to a rest, and after the last text of
//!   the document the rest has pages of its own (measured in mode 15).
//!
//! Declared:
//! - over the rest of a note mode 15 draws the continuation separator, which
//!   ends where the separator would;
//! - a note is cut at any line, whatever widow control says, and a row of a
//!   table in it is not cut;
//! - a continuation notice (§17.18.33) is not drawn;
//! - a note that a merged cell of a table refers to counts with the cell's last
//!   row, or where the page ends above that;
//! - the rest of a note keeps the width and the margins of the section that
//!   refers to it;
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
use crate::wml::paragraph::{LineHeight, ParagraphCache};
use crate::wml::story::{layout_story, position_part, position_story, BandEnd, StoryCache, StoryCut};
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
    /// The mark its reference has on that one's page, which its own one repeats.
    mark: Option<String>,
    band: Band,
    /// Where it goes on, if an earlier page refers to it.
    rest: Option<StoryCut>,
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
    /// Where they are cut, if they do not all fit: the page is full then.
    end: Option<BandEnd>,
    /// Whether the page has the room of the rest it starts with taken off.
    opened: bool,
    /// Whether no text goes beside the rest of a note.
    rest_alone: bool,
    /// Whether the page is all note.
    all_note: bool,
}

/// What a page has to hold of its text for the text to go on there: the lines
/// at its top, where they stand, and the notes that each refers to.
pub(crate) struct Opening {
    pub(crate) lines: LineHeight,
    pub(crate) y: f64,
    pub(crate) refs: Vec<Vec<NoteRef>>,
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
    /// have too little room under them. `refs` has those of each line, or
    /// nothing where none refers to any.
    pub(crate) fn is_overrun(self, lines: LineHeight, y: f64, refs: &[Vec<NoteRef>]) -> bool {
        let new = self.notes.height_of(self.book, refs);
        let lines = if self.notes.height + new > 0.0 { above_notes(lines) } else { lines };
        self.notes.end.is_some() || lines.overflows(y, self.notes.room(self.room) - new)
    }
}

/// What `lines` need where notes stand under them.
fn above_notes(lines: LineHeight) -> LineHeight {
    if legacy_layout() { lines } else { LineHeight::whole(lines.advance) }
}

impl NoteArea {
    /// The text from here on is that of `section`, which starts a page unless it
    /// is `carried` on on one.
    pub(crate) fn enter(&mut self, book: &NoteBook, section: &Section, carried: bool) {
        let geo = &section.geometry;
        self.band = Band { page: geo.width_px, left: geo.margin_left_px, right: geo.margin_right_px };
        self.one_column = geo.columns.len() == 1;
        self.beneath_text = self.one_column && section.notes.beneath_text;
        self.opened &= carried;
        if carried && self.one_column && self.end.is_none() {
            self.height = book.fill(&self.notes, None).height;
        }
    }

    /// Start the page, whose text has the height `room`, with the rest of the
    /// notes of the one before. `next` is what its text goes on with.
    pub(crate) fn open(&mut self, book: &NoteBook, room: f64, next: &dyn Fn() -> Option<Opening>) {
        if std::mem::replace(&mut self.opened, true) {
            return;
        }
        (self.height, self.end, self.all_note) = (0.0, None, false);
        self.rest_alone &= !self.notes.is_empty();
        if self.notes.is_empty() {
            return;
        }
        let end = BandEnd { bottom: room, clip: f64::NEG_INFINITY, roomiest: true };
        let stand = book.fill(&self.notes, Some(end));
        (self.height, self.end) = if stand.rest.is_empty() { (stand.height, None) } else { (room, Some(end)) };
        self.all_note = self.end.is_some() || self.rest_alone
            || next().is_some_and(|next| self.foot(book, room).is_overrun(next.lines, next.y, &next.refs));
    }

    /// Whether the page that was opened has no room for text.
    pub(crate) fn is_all_note(&self) -> bool {
        self.all_note
    }

    /// The page ends here whatever room it has left: at a break in the text, or
    /// after the `last` of it.
    pub(crate) fn break_page(&mut self, last: bool) {
        self.rest_alone = last || !legacy_layout();
    }

    /// Whether a rest is left that has pages of its own.
    pub(crate) fn has_pages_left(&self) -> bool {
        self.rest_alone && !self.notes.is_empty()
    }

    /// Whether no note stands on the page.
    pub(crate) fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// The area of a page in the same section with no note on it.
    pub(crate) fn fresh(&self) -> Self {
        Self { band: self.band, one_column: self.one_column, beneath_text: self.beneath_text, ..Self::default() }
    }

    /// What the notes leave of `room`, the height of the page's text.
    pub(crate) fn room(&self, room: f64) -> f64 {
        room - self.height
    }

    /// Where text ends on the page, whose height it has is `room`.
    pub(crate) fn foot<'a>(&'a self, book: &'a NoteBook, room: f64) -> Foot<'a> {
        Foot { notes: self, book, room }
    }

    /// How much more height the notes need for lines to stay that refer to
    /// `refs`, each to its own.
    pub(crate) fn height_of(&self, book: &NoteBook, refs: &[Vec<NoteRef>]) -> f64 {
        if !self.one_column || refs.iter().all(Vec::is_empty) {
            return 0.0;
        }
        let mut with = self.clone();
        let mut can_wait = 0.0;
        match refs.split_last() {
            Some((last, above)) if legacy_layout() => {
                with.add(book, above.iter().flatten());
                if let Some(of) = last.iter().find(|of| with.is_new(book, **of)) {
                    with.add(book, [of]);
                    can_wait = with.notes.iter().find(|note| note.of == *of).map_or(0.0, |note| book.below_first_line(note));
                }
            }
            _ => with.add(book, refs.iter().flatten()),
        }
        book.fill(&with.notes, None).height - can_wait - self.height
    }

    /// Whether `of` names a note that the page's text does not refer to yet.
    fn is_new(&self, book: &NoteBook, of: NoteRef) -> bool {
        !self.refs.contains(&of) && book.content(of).is_some()
    }

    fn add<'r>(&mut self, book: &NoteBook, refs: impl IntoIterator<Item = &'r NoteRef>) {
        for &of in refs {
            let is_new = self.is_new(book, of);
            if !self.refs.contains(&of) {
                self.refs.push(of);
            }
            if is_new {
                let mark = mark_on_page(of.0, of.1, &self.ids(of.0));
                self.notes.push(Note { of, mark, band: self.band, rest: None });
            }
        }
        self.notes.sort_by_key(|note| note.of.0 == NoteKind::End);
    }

    /// `lines` are placed at `y` on the page, whose text has the height `room`;
    /// `refs` has the notes that each refers to. Where those do not all fit
    /// under them they are cut, and the page is full.
    pub(crate) fn take(&mut self, book: &NoteBook, refs: &[Vec<NoteRef>], lines: LineHeight, y: f64, room: f64) {
        let before = self.notes.len();
        self.add(book, refs.iter().flatten());
        if self.notes.len() == before || !self.one_column || self.end.is_some() {
            return;
        }
        self.height = book.fill(&self.notes, None).height;
        let lines = above_notes(lines);
        if lines.overflows(y, room - self.height) {
            self.height = room - lines.needs_to(y);
            self.end = Some(BandEnd { bottom: self.height, clip: f64::NEG_INFINITY, roomiest: false });
        }
    }

    /// [`take`](Self::take) what merged cells of a table draw down to `y`, which
    /// `boxes` hold, where the page ends between two of its rows.
    pub(crate) fn take_boxes<'t>(&mut self, book: &NoteBook, boxes: Vec<MergedBox<'t>>, y: f64, room: f64) -> Vec<MergedBox<'t>> {
        if !book.is_empty() {
            self.take(book, &refs_on(boxes.iter().flat_map(|merged| &merged.lines)), LineHeight::whole(0.0), y, room);
        }
        boxes
    }

    /// The notes of `kind` the page's text refers to.
    fn ids(&self, kind: NoteKind) -> Vec<i64> {
        self.refs.iter().filter(|of| of.0 == kind).map(|of| of.1).collect()
    }

    /// The text of `page` is all placed and ends at `text_bottom`: put its notes
    /// there, the last one ending at `foot`, and go on to the next page with
    /// what is left of them.
    pub(crate) fn finish(&mut self, book: &NoteBook, page: &mut PageLayout, text_bottom: f64, foot: f64) {
        (page.footnote_ids, page.endnote_ids) = (self.ids(NoteKind::Foot), self.ids(NoteKind::End));
        let mut stand = book.fill(&self.notes, self.end);
        let top = foot - stand.height;
        stand.placed.shift_down(if self.beneath_text { top.min(text_bottom) } else { top });
        page.notes = stand.placed;
        *self = Self { notes: stand.rest, rest_alone: self.rest_alone, ..self.fresh() };
    }
}

/// Notes as they stand under a separator.
#[derive(Default)]
struct Stand {
    /// From 0 down.
    placed: PlacedStory,
    /// How far down they reach.
    height: f64,
    /// What has no room.
    rest: Vec<Note>,
}

/// What a story the book has laid out depends on: the note, or which of its own
/// separators, the mark it repeats, and its width.
type StoryKey = (Result<NoteRef, usize>, Option<String>, u64);

/// The notes of a document, laid out as its pages need them.
pub(crate) struct NoteBook<'a> {
    doc: &'a WmlRenderer,
    fonts: &'a FontCache,
    /// The separator and the continuation separator of a document whose settings
    /// list none.
    plain_separators: [[BlockContent; 1]; 2],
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
        let plain = |rule: RunContent| {
            let run = Run { run_content: vec![rule], ..Default::default() };
            [BlockContent::P(Box::new(Paragraph {
                p_pr: Some(Box::new(ParagraphProperties { spacing: Some(Box::new(single.clone())), ..Default::default() })),
                paragraph_content: vec![ParagraphContent::R(Box::new(run))],
                ..Default::default()
            }))]
        };
        let plain_separators = [
            plain(RunContent::Separator(Box::new(CTEmpty))),
            plain(RunContent::ContinuationSeparator(Box::new(CTEmpty))),
        ];
        Self { doc, fonts, plain_separators, laid_out: RefCell::default() }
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

    /// The story of a separator of the notes, for notes like `below`; of the
    /// continuation separator where they are `continued`.
    fn separator(&self, below: &Note, continued: bool) -> Option<Rc<StoryCache>> {
        let kind = below.of.0;
        let which = if continued { STFtnEdn::ContinuationSeparator } else { STFtnEdn::Separator };
        let separators = self.entries(kind).values().filter(|n| n.r#type == Some(which));
        let (key, content) = match separators.min_by_key(|n| n.id) {
            Some(note) => (Ok((kind, note.id)), note.block_content.as_slice()),
            None => (Err(usize::from(continued)), self.plain_separators[usize::from(continued)].as_slice()),
        };
        self.story((key, None, below.band.width().to_bits()), kind, content)
    }

    fn story_of(&self, note: &Note) -> Option<Rc<StoryCache>> {
        let key = (Ok(note.of), note.mark.clone(), note.band.width().to_bits());
        self.story(key, note.of.0, self.content(note.of)?)
    }

    /// The height of `note` below its first line, or its first row.
    fn below_first_line(&self, note: &Note) -> f64 {
        let Some(story) = self.story_of(note) else { return 0.0 };
        let end = BandEnd { bottom: f64::NEG_INFINITY, clip: f64::NEG_INFINITY, roomiest: true };
        let Band { page, left, right } = note.band;
        story.total_height - position_part(&story, &StoryCut::default(), Some(end), 0.0, page, left, right, None).bottom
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

    /// `notes` under their separator, down to where one has no room above `end`.
    /// The one place that turns notes into what stands on a page.
    fn fill(&self, notes: &[Note], end: Option<BandEnd>) -> Stand {
        let mut stand = Stand::default();
        let Some(first) = notes.first() else { return stand };
        let continued = first.rest.is_some();
        let drawn = self.separator(first, continued);
        // Which one the notes leave room for.
        let counts = if continued && !legacy_layout() { self.separator(first, false) } else { drawn.clone() };
        let mut bottom = counts.as_ref().map_or(0.0, |s| s.total_height);
        let separator = drawn.map(|s| {
            let Band { page, left, right } = first.band;
            position_story(&s, bottom - s.total_height, page, left, right, None)
        });
        let mut above = counts;
        for (i, note) in notes.iter().enumerate() {
            let Some(story) = self.story_of(note) else { continue };
            let from = note.rest.clone().unwrap_or_default();
            let last = above.as_ref().and_then(|above| BlockCache::paragraph_before(&above.blocks, above.blocks.len()));
            let top = bottom + story.space_below(last, &from);
            let end = end.map(|end| BandEnd { roomiest: end.roomiest && i == 0, ..end });
            let Band { page, left, right } = note.band;
            let mut part = position_part(&story, &from, end, top, page, left, right, None);
            if part.cut.is_none() || !part.placed.is_empty() {
                bottom = part.bottom;
            }
            stand.placed.lines.append(&mut part.placed.lines);
            stand.placed.rows.append(&mut part.placed.rows);
            if let Some(cut) = part.cut {
                let waiting = notes[i + 1..].iter().map(|note| Note { rest: note.rest.clone().or(Some(StoryCut::default())), ..note.clone() });
                stand.rest = std::iter::once(Note { rest: Some(cut), ..note.clone() }).chain(waiting).collect();
                break;
            }
            above = Some(story);
        }
        // A separator stands over notes only.
        if !stand.placed.is_empty() || stand.rest.is_empty() {
            stand.height = bottom;
            if let Some(mut separator) = separator {
                separator.lines.append(&mut stand.placed.lines);
                separator.rows.append(&mut stand.placed.rows);
                stand.placed = separator;
            }
        }
        stand
    }
}

/// The notes that `items` refer to, in their order.
fn refs_in<'i>(items: impl Iterator<Item = &'i Item>) -> Vec<NoteRef> {
    let mut refs: Vec<(u32, NoteRef)> = items.filter_map(|item| Some((item.line_order, item.note()?))).collect();
    refs.sort_by_key(|&(order, _)| order);
    refs.into_iter().map(|(_, note)| note).collect()
}

/// The notes that each of the `lines` of a table refers to, of those that refer
/// to any. A reference that no item writes a mark for does not count there.
pub(crate) fn refs_on<'l>(lines: impl Iterator<Item = &'l PagedLine>) -> Vec<Vec<NoteRef>> {
    lines.map(|line| refs_in(line.segments.iter().flat_map(|s| &s.items))).filter(|refs| !refs.is_empty()).collect()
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
