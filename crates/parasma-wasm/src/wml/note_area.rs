//! The footnotes on a page (§17.11): which stand there, where, and where the text
//! above them ends. And the endnotes, which are text themselves: [`Endnotes`]
//! puts them after that of the document or of their section (§17.11.22), and the
//! page loop does not tell them from it. Below, a note is a footnote.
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
//! Notes that stand across the columns of a page take their room from all of
//! them, also from those already full when a later one refers to a note. The page
//! is laid out again then, with that room left from the start ([`Lesson`]).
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
//! | In a section in columns | notes stand in as many, filled evenly, under one separator, and take room from every column | a note stands in the column of its line and takes room there |
//! | A continuous section below a note | goes on on the page, above the note | starts a new page (§17.18.77) |
//!
//! In mode 15 `w15:footnoteColumns` sets another number of columns for the notes
//! (measured for 1).
//!
//! Endnotes follow the last line of the text at once, their separator first, in
//! the columns of the section it ends, and go on over the pages as text does, with
//! no separator there (measured in mode 15, and taken to hold before it).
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
//! - the rest of a note keeps the columns of the section that refers to it; in
//!   the modes before 15 its width alone, and goes on in the next column, or, if
//!   it is wider than that, under all the columns of the next page;
//! - in columns of unlike widths the notes are all as wide as the narrowest, and
//!   those of two sections with unlike columns stand one group below the other;
//! - a line of a later column goes on to the next page, and the page ends above
//!   it, where the page has no room for it once all its columns end above its
//!   note;
//! - notes stand right under the text only in a section of one column;
//! - what an endnote holds does what it does in the text: a page break in it
//!   starts a page, and a picture or text box floating in it stands there and is
//!   wrapped around (not measured);
//! - a note stands at the foot of the page over whatever floats there, where Word
//!   sets it above a picture (measured in mode 15);
//! - a reference in a text box, a header or a footer brings no note, and no
//!   endnote;
//! - each note counts its lists afresh ([`layout_story`]), and so does each
//!   endnote; neither keeps to the document grid (§17.6.5);
//! - a picture or text box floating in a footnote is not drawn.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use ooxml_wml::types::{
    BlockContent, CTEmpty, CTSpacing, FootnoteEndnote, Paragraph, ParagraphContent, ParagraphProperties, Run,
    RunContent, STFtnEdn, STLineSpacingRule,
};

use crate::engine::fonts::FontCache;
use crate::memory::{is_full, Room};
use crate::wml::linebreak::{Item, OPEN_COMMENT_IDS};
use crate::wml::loader::Section;
use crate::wml::notes::{mark, mark_on_page, within_note, NoteKind};
use crate::wml::page::{BlockCache, PageLayout, PagedLine, PlacedStory};
use crate::wml::paragraph::{LineHeight, ParagraphCache};
use crate::wml::section::ColumnDef;
use crate::wml::select::{NoteText, ParaCapture};
use crate::wml::story::{layout_story, measure_part, position_part, position_story, BandEnd, StoryCache, StoryCut};
use crate::wml::table::MergedBox;
use crate::wml::vml::PageBox;
use crate::{legacy_layout, WmlRenderer};

/// The columns that notes are set in, all of one width, on `page`, px.
#[derive(Clone, Default)]
struct Band {
    page: PageBox,
    width: f64,
    /// Where each starts.
    lefts: Rc<[f64]>,
}

impl Band {
    fn of(page: PageBox, columns: &[ColumnDef]) -> Self {
        let width = columns.iter().map(|c| c.width_px).fold(f64::INFINITY, f64::min);
        Self { page, width, lefts: columns.iter().map(|c| c.x_offset_px).collect() }
    }

    /// Whether the notes of `other` can stand beside its own.
    fn is_beside(&self, other: &Band) -> bool {
        (self.page.width, self.width, &self.lefts) == (other.page.width, other.width, &other.lefts)
    }

    /// From the left of the first to the right of the last.
    fn across(&self) -> (f64, f64) {
        match *self.lefts {
            [left, .., last] => (left, last + self.width - left),
            [left] => (left, self.width),
            [] => (0.0, self.width),
        }
    }
}

/// A footnote on a page.
#[derive(Clone)]
struct Note {
    id: i64,
    /// The mark its reference has on that one's page, which its own one repeats.
    mark: Option<String>,
    /// What it holds, as wide as a column of `band`.
    story: Rc<StoryCache>,
    band: Band,
    /// Where it goes on, if an earlier page or column refers to it.
    rest: Option<StoryCut>,
}

/// What laying a page out has shown about its notes, for laying it out again.
/// Lines of later columns refer to notes that take their room from every column,
/// also from those before, which are full by then. The more of these notes the
/// page leaves room for, the fewer of their lines it reaches; so the most that it
/// can hold are found by halving.
#[derive(Clone, Default)]
pub(crate) struct Lesson {
    /// Those notes in order, each with the height that the page needs up to it.
    climb: Rc<[(i64, f64)]>,
    /// How many of them the page has room for from the start.
    tried: usize,
    /// How many it can hold for sure, and the least that are too many.
    bounds: (usize, usize),
    /// Whether the search is over: the line of the next one goes on to the next
    /// page.
    is_last: bool,
}

impl Lesson {
    fn height(&self) -> f64 {
        self.tried.checked_sub(1).map_or(0.0, |last| self.climb[last].1)
    }

    fn goes_on(&self, id: i64) -> bool {
        self.is_last && self.climb.get(self.tried).is_some_and(|next| next.0 == id)
    }
}

/// The footnotes on the page that is being filled, or in its column where each
/// column has its own.
#[derive(Clone, Default)]
pub(crate) struct NoteArea {
    /// Where the notes of the section stand: one band for all its columns, or
    /// one for each.
    bands: Rc<[Band]>,
    /// The column of the section that is being filled.
    column: usize,
    /// Whether each column has its own notes, and makes room for no others.
    per_column: bool,
    /// Whether its notes stand right under its text.
    beneath_text: bool,
    /// What the page's text refers to, in its order.
    refs: Vec<i64>,
    notes: Vec<Note>,
    /// The height that text leaves the notes, their separator with them.
    height: f64,
    /// Where they are cut, if they do not all fit: the page is full then.
    end: Option<BandEnd>,
    /// Whether the page has the room of the rest it starts with taken off.
    opened: bool,
    /// Whether no text goes beside the rest of a note.
    rest_alone: bool,
    /// Whether no text goes on the page, or in the column, from here on.
    full: bool,
    /// What laying it out before has shown.
    learned: Lesson,
    /// The notes of later columns that it left too little room for, each with the
    /// height that they need up to it.
    climb: Vec<(i64, f64)>,
    /// Whether it cannot be laid out again.
    final_try: bool,
}

/// What a page has to hold of its text for the text to go on there: the lines
/// at its top, where they stand, and the notes that each refers to.
pub(crate) struct Opening {
    pub(crate) lines: LineHeight,
    pub(crate) y: f64,
    pub(crate) refs: Vec<Vec<i64>>,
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
    pub(crate) fn is_overrun(self, lines: LineHeight, y: f64, refs: &[Vec<i64>]) -> bool {
        let new = self.notes.height_of(self.book, refs);
        let lines = if self.notes.taken() + new > 0.0 { above_notes(lines) } else { lines };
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
    pub(crate) fn enter(&mut self, section: &Section, carried: bool) {
        let geo = &section.geometry;
        let page = PageBox::of(geo);
        self.bands = if legacy_layout() {
            geo.columns.iter().map(|column| Band::of(page, std::slice::from_ref(column))).collect()
        } else {
            Rc::new([Band::of(page, &geo.note_columns)])
        };
        self.column = 0;
        self.beneath_text = geo.columns.len() == 1 && section.notes.beneath_text;
        self.opened &= carried;
        self.learned = Lesson::default();
    }

    /// Whether a note stands on the page of the text above a continuous section
    /// break, so that the next section starts a page (§17.18.77). `placed` is
    /// that page.
    pub(crate) fn parts_sections(&self, placed: &PageLayout) -> bool {
        legacy_layout() && !(self.is_empty() && placed.notes.is_empty())
    }

    /// Where the notes of the column being filled are set.
    fn band(&self) -> Band {
        self.bands.get(self.column).or(self.bands.first()).cloned().unwrap_or_default()
    }

    /// Start `column` of the page, whose text has the height `room` and goes on
    /// at `y`, with the rest of the notes that the page or the column before
    /// leaves. `next` is what the text goes on with. The page is on its
    /// `final_try` if it cannot be laid out again.
    pub(crate) fn open(&mut self, book: &NoteBook, column: usize, y: f64, room: f64, final_try: bool, next: &dyn Fn() -> Option<Opening>) {
        self.final_try = final_try;
        let starts = !std::mem::replace(&mut self.opened, true);
        if !starts && column == self.column {
            return;
        }
        (self.column, self.full) = (column, false);
        if starts {
            (self.height, self.end, self.per_column) = (0.0, None, legacy_layout());
            self.rest_alone &= !self.notes.is_empty();
        }
        // The first lines of a page stand there whatever they refer to.
        if self.notes.is_empty() && !self.reaches_back() {
            return;
        }
        if starts {
            if legacy_layout() {
                let lefts = self.band().lefts;
                self.notes.iter_mut().for_each(|note| note.band.lefts = lefts.clone());
            }
            // The rest of a note that is wider than its column stands under all of
            // them, and waits for a page if the first is full.
            self.per_column &= self.notes.iter().all(|note| note.band.width < self.band().width + 0.5);
            let waits = column > 0 && !self.per_column;
            // A column that starts below another section has less room than the
            // next page.
            let under = room - y;
            let end = BandEnd { bottom: if waits { f64::NEG_INFINITY } else { under }, clip: f64::NEG_INFINITY, roomiest: !waits && y == 0.0 };
            let stand = book.fill(&self.notes, Some(end));
            (self.height, self.end) = if stand.rest.is_none() { (stand.height, None) } else { (under, Some(end)) };
        }
        self.full = self.end.is_some() || self.rest_alone || next().is_some_and(|next| {
            (self.taken() > 0.0 || !next.refs.iter().all(Vec::is_empty))
                && self.foot(book, room).is_overrun(next.lines, y + next.y, &next.refs)
        });
    }

    /// Whether the column that was opened has no room for text.
    pub(crate) fn is_full(&self) -> bool {
        self.full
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
        Self { bands: self.bands.clone(), column: self.column, beneath_text: self.beneath_text, ..Self::default() }
    }

    /// The height that the text leaves the notes in every column.
    fn taken(&self) -> f64 {
        self.height.max(self.learned.height())
    }

    /// What the notes leave of `room`, the height of the page's text.
    pub(crate) fn room(&self, room: f64) -> f64 {
        room - self.taken()
    }

    /// Whether the notes take their height from columns that are full.
    fn reaches_back(&self) -> bool {
        self.column > 0 && !self.per_column
    }

    /// What the page has to be laid out again with, now that its text ends;
    /// nothing if it leaves its notes the room they need. For `n` notes of later
    /// columns that is no oftener than `log2(n) + 3` times: once with room for all
    /// of them, once for each halving, and once with the line of the first one too
    /// many sent on.
    pub(crate) fn lesson(&self) -> Option<Lesson> {
        let Lesson { climb, tried, bounds, is_last } = &self.learned;
        let held = climb.iter().take_while(|(_, height)| *height <= self.height).count();
        if !self.climb.is_empty() && (held == *tried || *is_last) {
            // The first time; or something else has moved the text, or a line did
            // not go on, and this has room for its note after all.
            let climb: Rc<[_]> = climb[..*tried].iter().chain(&self.climb).copied().collect();
            return Some(Lesson { tried: climb.len(), bounds: (*tried, climb.len() + 1), climb, is_last: *is_last });
        }
        if held == *tried || *is_last {
            return None;
        }
        let (fit, over) = if held > *tried { (*tried, held + 1) } else { (held, *tried) };
        let bounds @ (fit, over) = (fit.max(bounds.0), over.min(bounds.1));
        let is_last = over < fit + 2;
        Some(Lesson { climb: climb.clone(), tried: if is_last { fit } else { (fit + over) / 2 }, bounds, is_last })
    }

    /// Lay the page out by `lesson` from here on.
    pub(crate) fn learn(&mut self, lesson: Lesson) {
        self.learned = lesson;
    }

    /// Where text ends on the page, whose height it has is `room`.
    pub(crate) fn foot<'a>(&'a self, book: &'a NoteBook, room: f64) -> Foot<'a> {
        Foot { notes: self, book, room }
    }

    /// How much more height the notes need for lines to stay that refer to
    /// `refs`, each to its own; no height is enough for lines that go on to the
    /// next page for one of them.
    pub(crate) fn height_of(&self, book: &NoteBook, refs: &[Vec<i64>]) -> f64 {
        if refs.iter().all(Vec::is_empty) {
            return 0.0;
        }
        let mut with = self.clone();
        let mut can_wait = 0.0;
        match refs.split_last() {
            Some((last, above)) if legacy_layout() => {
                with.add(book, above.iter().flatten());
                if let Some(id) = last.iter().find(|id| with.is_new(book, **id)) {
                    with.add(book, [id]);
                    can_wait = with.notes.last().map_or(0.0, |note| below_first_line(&note.story));
                }
            }
            _ => with.add(book, refs.iter().flatten()),
        }
        let new = (book.fill(&with.notes, None).height - can_wait - self.taken()).max(0.0);
        let goes_on = |id: &i64| self.learned.goes_on(*id);
        if new > 0.0 && self.final_try && self.reaches_back() || refs.iter().flatten().any(goes_on) { f64::INFINITY } else { new }
    }

    /// Whether `id` names a note that the page's text does not refer to yet.
    fn is_new(&self, book: &NoteBook, id: i64) -> bool {
        !self.refs.contains(&id) && content(&book.doc.footnotes, id).is_some()
    }

    fn add<'r>(&mut self, book: &NoteBook, refs: impl IntoIterator<Item = &'r i64>) {
        for &id in refs {
            let is_new = self.is_new(book, id);
            if !self.refs.contains(&id) {
                self.refs.push(id);
            }
            if is_new {
                let (mark, band) = (mark_on_page(id, &self.refs), self.band());
                self.notes.extend(book.story_of(id, &mark, &band).map(|story| Note { id, mark, story, band, rest: None }));
            }
        }
    }

    /// `lines` are placed at `y` on the page, whose text has the height `room`;
    /// `refs` has the notes that each refers to. Where those do not all fit
    /// under them they are cut, and the page is full.
    pub(crate) fn take(&mut self, book: &NoteBook, refs: &[Vec<i64>], lines: LineHeight, y: f64, room: f64) {
        let before = self.notes.len();
        self.add(book, refs.iter().flatten());
        if self.notes.len() == before || self.end.is_some() {
            return;
        }
        let taken = self.taken();
        self.height = book.fill(&self.notes, None).height;
        let lines = above_notes(lines);
        if lines.overflows(y, room - self.height) {
            self.height = room - lines.needs_to(y);
            self.end = Some(BandEnd { bottom: self.height, clip: f64::NEG_INFINITY, roomiest: false });
        }
        if self.height > taken && self.reaches_back() {
            self.climb.extend(self.refs.last().map(|id| (*id, self.height)));
        }
    }

    /// [`take`](Self::take) what merged cells of a table draw down to `y`, which
    /// `boxes` hold, where the page ends between two of its rows.
    pub(crate) fn take_boxes<'t>(&mut self, book: &NoteBook, boxes: Vec<MergedBox<'t>>, y: f64, room: f64) -> Vec<MergedBox<'t>> {
        if book.count > 0 {
            self.take(book, &refs_on(boxes.iter().flat_map(|merged| &merged.lines)), LineHeight::whole(0.0), y, room);
        }
        boxes
    }

    /// The text of a column of `page` is all placed, and another column follows.
    /// If each has its own notes, put those of this one there, the last one
    /// ending at `foot`, and go on with what is left of them.
    pub(crate) fn leave_column(&mut self, book: &NoteBook, page: &mut PageLayout, foot: f64) {
        if self.per_column {
            self.put(book, page, foot, foot);
        }
    }

    /// The text of `page` is all placed and ends at `text_bottom`: put its notes
    /// there, the last one ending at `foot`, and go on to the next page with
    /// what is left of them.
    pub(crate) fn finish(&mut self, book: &NoteBook, page: &mut PageLayout, text_bottom: f64, foot: f64) {
        self.put(book, page, text_bottom, foot);
        self.refs.clear();
    }

    fn put(&mut self, book: &NoteBook, page: &mut PageLayout, text_bottom: f64, foot: f64) {
        page.footnote_ids = self.refs.clone();
        for note in &self.notes {
            book.text.borrow_mut().set_mark((NoteKind::Foot, note.id), &note.mark);
        }
        let stand = book.fill(&self.notes, self.end);
        let mut placed = stand.place(&self.notes);
        let top = foot - stand.height;
        placed.shift_down(if self.beneath_text { top.min(text_bottom) } else { top });
        page.notes.append_text(placed);
        *self = Self { notes: stand.goes_on(&self.notes), rest_alone: self.rest_alone, refs: std::mem::take(&mut self.refs), ..self.fresh() };
    }
}

/// How footnotes stand under a separator, from 0 down. A page tries this for each
/// of its lines that refers to one, so it only says where they are to stand;
/// [`place`](Self::place) puts them there once the page is full.
#[derive(Default)]
struct Stand {
    /// The separator that is drawn, and its top.
    separator: Option<(Rc<StoryCache>, f64)>,
    parts: Vec<NotePart>,
    /// How far down they reach.
    height: f64,
    /// Where the first one that does not have all its room goes on. Those after
    /// it have none.
    rest: Option<(usize, StoryCut)>,
    /// The least height to which the columns have to go to hold more of them.
    needs: f64,
}

/// What one column holds of a footnote, which is number `note` of those that
/// stand there, as [`position_part`] places it.
struct NotePart {
    note: usize,
    from: StoryCut,
    end: Option<BandEnd>,
    top: f64,
    left: f64,
}

impl Stand {
    /// `notes`, for which this is worked out, as they stand.
    fn place(&self, notes: &[Note]) -> PlacedStory {
        let mut placed = PlacedStory::default();
        if let (Some((separator, top)), Some(Note { band, .. })) = (&self.separator, notes.first()) {
            let (left, width) = band.across();
            placed.append_text(position_story(separator, *top, band.page.width, left, band.page.width - left - width, None));
        }
        for NotePart { note, from, end, top, left } in &self.parts {
            let Note { story, band: Band { page, width, .. }, .. } = &notes[*note];
            placed.append_text(position_part(story, from, *end, *top, page.width, *left, page.width - left - width, None).0);
        }
        placed
    }

    /// What of `notes` another column or page goes on with.
    fn goes_on(&self, notes: &[Note]) -> Vec<Note> {
        let Some((first, cut)) = &self.rest else { return Vec::new() };
        let mut rest = notes[*first..].to_vec();
        rest.iter_mut().for_each(|note| { note.rest.get_or_insert_default(); });
        rest[0].rest = Some(cut.clone());
        rest
    }
}

/// The height of `story`, a note's, below its first line, or its first row.
fn below_first_line(story: &StoryCache) -> f64 {
    let end = BandEnd { bottom: f64::NEG_INFINITY, clip: f64::NEG_INFINITY, roomiest: true };
    story.total_height - measure_part(story, &StoryCut::default(), Some(end), 0.0).bottom
}

/// What a story the book has laid out depends on: the note, or which of the two
/// separators, the mark it repeats, its width, and the page ([`PageBox::key`]).
type StoryKey = (Result<i64, usize>, Option<String>, u64, [u64; 6]);

/// Whether a reference can name `entry`, which it cannot if that is a separator
/// or a continuation notice (§17.18.33).
fn is_note(entry: &FootnoteEndnote) -> bool {
    entry.r#type.is_none_or(|t| t == STFtnEdn::Normal)
}

/// What the one of `notes` that a reference names `id` holds.
fn content(notes: &HashMap<i64, FootnoteEndnote>, id: i64) -> Option<&[BlockContent]> {
    notes.get(&id).filter(|note| is_note(note)).map(|note| note.block_content.as_slice())
}

/// The endnotes that the text refers to. They stand after it, as more of it
/// (§17.11.22).
#[derive(Default)]
pub(crate) struct Endnotes {
    seen: HashSet<i64>,
    /// Those that stand nowhere yet.
    waiting: Vec<i64>,
}

impl Endnotes {
    /// Take up those that `text` refers to, the text of a section, `width` wide,
    /// and put them after it with the others that wait if they are `due` there, as
    /// many as the memory has room for.
    pub(crate) fn follow(&mut self, book: &NoteBook, text: &mut Vec<BlockCache>, width: f64, due: bool) {
        let endnotes = &book.doc.endnotes;
        if endnotes.is_empty() {
            return;
        }
        for block in text.iter() {
            block.for_each_paragraph(&mut |p| {
                self.waiting.extend(p.endnote_ids.iter().filter(|id| content(endnotes, **id).is_some() && self.seen.insert(**id)));
            });
        }
        if !due || self.waiting.is_empty() {
            return;
        }
        let separator = book.separator(NoteKind::End, false);
        let notes = self.waiting.drain(..).filter_map(|id| Some((Some(id), mark(NoteKind::End, id), content(endnotes, id)?)));
        for (id, mark, content) in std::iter::once((None, None, separator)).chain(notes) {
            if is_full() {
                return;
            }
            text.extend(book.lay_out(NoteKind::End, id, mark, content, width).into_iter().flat_map(|story| story.blocks));
        }
    }
}

/// The footnotes of a document, laid out as its pages need them.
pub(crate) struct NoteBook<'a> {
    doc: &'a WmlRenderer,
    fonts: &'a FontCache,
    /// How large the memory gets for the footnotes, bytes, and whether that cut one
    /// short. The endnotes have the room of their section's text.
    memory: u64,
    pub(crate) cut: Cell<bool>,
    /// How many of them there are.
    pub(crate) count: usize,
    /// The separator and the continuation separator of a document whose settings
    /// list none.
    plain_separators: [[BlockContent; 1]; 2],
    /// Those that the document has for its footnotes, and for its endnotes.
    own_separators: [[Option<&'a [BlockContent]>; 2]; 2],
    laid_out: RefCell<HashMap<StoryKey, Rc<StoryCache>>>,
    /// What can be copied of them and of the endnotes.
    text: RefCell<NoteText>,
}

impl<'a> NoteBook<'a> {
    pub(crate) fn new(doc: &'a WmlRenderer, fonts: &'a FontCache, memory: u64) -> Self {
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
        let own_separators = [&doc.footnotes, &doc.endnotes].map(|notes| {
            [STFtnEdn::Separator, STFtnEdn::ContinuationSeparator].map(|which| {
                let own = notes.values().filter(|n| n.r#type == Some(which)).min_by_key(|n| n.id);
                own.map(|note| note.block_content.as_slice())
            })
        });
        let count = doc.footnotes.values().filter(|note| is_note(note)).count();
        Self { doc, fonts, memory, cut: Cell::new(false), count, plain_separators, own_separators, laid_out: RefCell::default(), text: RefCell::default() }
    }

    /// What can be copied of the notes, once they all stand on their pages.
    pub(crate) fn into_text(self) -> NoteText {
        self.text.into_inner()
    }

    /// What the separator of the notes of `kind` holds, or their continuation
    /// separator where they are `continued`.
    fn separator(&self, kind: NoteKind, continued: bool) -> &[BlockContent] {
        let which = usize::from(continued);
        self.own_separators[kind as usize][which].unwrap_or(&self.plain_separators[which])
    }

    fn separator_over(&self, notes: &Note, continued: bool) -> Option<Rc<StoryCache>> {
        let page = notes.band.page;
        let key = (Err(usize::from(continued)), None, notes.band.across().1.to_bits(), page.key());
        self.story(key, page, || Some(self.separator(NoteKind::Foot, continued)))
    }

    /// What the note `id` holds, which has the mark `mark`, in a column of `band`.
    fn story_of(&self, id: i64, mark: &Option<String>, band: &Band) -> Option<Rc<StoryCache>> {
        self.story((Ok(id), mark.clone(), band.width.to_bits(), band.page.key()), band.page, || content(&self.doc.footnotes, id))
    }

    /// The story of `content` for `page`, laid out the first time `key` asks for it.
    fn story<'c>(&self, key: StoryKey, page: PageBox, content: impl FnOnce() -> Option<&'c [BlockContent]>) -> Option<Rc<StoryCache>> {
        if let Some(story) = self.laid_out.borrow().get(&key) {
            return Some(story.clone());
        }
        let _page_sizes = page.publish();
        let room = Room::up_to(self.memory);
        let story = Rc::new(self.lay_out(NoteKind::Foot, key.0.ok(), key.1.clone(), content()?, f64::from_bits(key.2))?);
        self.cut.set(self.cut.get() || room.was_cut());
        drop(room);
        self.laid_out.borrow_mut().insert(key, story.clone());
        Some(story)
    }

    /// The story of `content` at the width `width`: that of the note `id` of
    /// `kind`, which has the mark `mark`, or a separator, which is no text to
    /// select. `None` if it cannot be laid out, which nothing in it can cause.
    fn lay_out(&self, kind: NoteKind, id: Option<i64>, mark: Option<String>, content: &[BlockContent], width: f64) -> Option<StoryCache> {
        // The comments open in the text around a reference do not reach into
        // its note.
        let open = OPEN_COMMENT_IDS.with(RefCell::take);
        let lay_out = |capture: Option<&mut ParaCapture>| within_note(kind, mark, || layout_story(
            content, self.fonts, width, &self.doc.style_ctx, self.doc.default_ppr.as_ref(),
            self.doc.default_tab_stop_px, &self.doc.theme_fonts, &self.doc.numbering_levels, None, capture,
        ));
        let story = match id {
            Some(id) => self.text.borrow_mut().capture((kind, id), |capture| lay_out(Some(capture))),
            None => lay_out(None),
        };
        OPEN_COMMENT_IDS.with(|c| c.replace(open));
        story.ok()
    }

    /// `notes` under their separator, down to where one has no room above `end`.
    /// The one place that says how notes stand on a page.
    fn fill(&self, notes: &[Note], end: Option<BandEnd>) -> Stand {
        let mut stand = Stand::default();
        let Some(first) = notes.first() else { return stand };
        let continued = first.rest.is_some();
        let drawn = self.separator_over(first, continued);
        // Which one the notes leave room for.
        let counts = if continued && !legacy_layout() { self.separator_over(first, false) } else { drawn.clone() };
        stand.height = counts.as_ref().map_or(0.0, |s| s.total_height);
        stand.separator = drawn.map(|s| (s.clone(), stand.height - s.total_height));
        let (mut above, mut done) = (counts.as_deref(), 0);
        while done < notes.len() && stand.rest.is_none() {
            let group = done..done + notes[done..].iter().take_while(|note| note.band.is_beside(&notes[done].band)).count();
            let columns = pour_evenly(&notes[..group.end], done, stand.height, above, end);
            stand.parts.extend(columns.parts);
            (stand.height, stand.rest) = (columns.height, columns.rest);
            above = Some(&notes[group.end - 1].story);
            done = group.end;
        }
        // A separator stands over notes only.
        if stand.parts.is_empty() && stand.rest.is_some() {
            (stand.height, stand.separator) = (0.0, None);
        }
        stand
    }
}

/// Those of `notes` from number `first` on, which have one band, from `top` down
/// in its columns, below the story `above`: each column as tall as the next, and
/// none below `end`.
fn pour_evenly(notes: &[Note], first: usize, top: f64, above: Option<&StoryCache>, end: Option<BandEnd>) -> Stand {
    let columns = &*notes[first].band.lefts;
    if columns.len() > 1 {
        // A line does not divide, so the mean height can be too little. Then
        // it is the next one that holds one more line.
        let mut bottom = top + (pour(notes, first, &columns[..1], top, above, None).height - top) / columns.len() as f64;
        while end.is_none_or(|end| bottom < end.bottom) {
            let even = BandEnd { bottom, clip: f64::NEG_INFINITY, roomiest: false };
            let stand = pour(notes, first, columns, top, above, Some(even));
            if stand.rest.is_none() {
                return stand;
            }
            bottom = stand.needs;
        }
    }
    pour(notes, first, columns, top, above, end)
}

/// Those of `notes` from number `first` on, from `top` down in one column after
/// another of those that start at `lefts`, each full down to `end`.
fn pour(notes: &[Note], first: usize, lefts: &[f64], top: f64, above: Option<&StoryCache>, end: Option<BandEnd>) -> Stand {
    let start = notes[first].rest.clone().unwrap_or_default();
    let mut stand = Stand { height: top, rest: Some((first, start)), needs: f64::INFINITY, ..Stand::default() };
    for &left in lefts {
        let Some((first, mut from)) = stand.rest.take() else { break };
        let (mut above, mut bottom) = (above, top);
        for (i, Note { story, .. }) in notes.iter().enumerate().skip(first) {
            if i > first {
                from = notes[i].rest.clone().unwrap_or_default();
            }
            let last = above.and_then(|above| BlockCache::paragraph_before(&above.blocks, above.blocks.len()));
            let top = bottom + story.space_below(last, &from);
            let end = end.map(|end| BandEnd { roomiest: end.roomiest && i == first, ..end });
            let part = measure_part(story, &from, end, top);
            if part.cut.is_none() || !part.is_empty {
                bottom = part.bottom;
            }
            if !part.is_empty {
                stand.parts.push(NotePart { note: i, from: std::mem::take(&mut from), end, top, left });
            }
            if let Some(cut) = part.cut {
                stand.needs = stand.needs.min(part.needs);
                stand.rest = Some((i, cut));
                break;
            }
            above = Some(story);
        }
        stand.height = stand.height.max(bottom);
    }
    stand
}

/// The footnotes that `items` refer to, in their order.
fn refs_in<'i>(items: impl Iterator<Item = &'i Item>) -> Vec<i64> {
    let mut refs: Vec<(u32, i64)> = items.filter_map(|item| Some((item.line_order, item.footnote_id?))).collect();
    refs.sort_by_key(|&(order, _)| order);
    refs.into_iter().map(|(_, id)| id).collect()
}

/// The footnotes that each of the `lines` of a table refers to, of those that refer
/// to any. A reference that no item writes a mark for does not count there.
pub(crate) fn refs_on<'l>(lines: impl Iterator<Item = &'l PagedLine>) -> Vec<Vec<i64>> {
    lines.map(|line| refs_in(line.segments.iter().flat_map(|s| &s.items))).filter(|refs| !refs.is_empty()).collect()
}

impl ParagraphCache {
    /// The footnotes each of its `lines` refers to, or nothing where the paragraph
    /// refers to none.
    pub(crate) fn refs_of(&self, lines: Range<usize>) -> Vec<Vec<i64>> {
        if self.footnote_ids.is_empty() {
            return Vec::new();
        }
        lines.map(|i| self.refs_on(self.lines[i].items.iter(), i == 0)).collect()
    }

    /// The footnotes a line of the paragraph refers to, which holds `items`. Those
    /// that no item writes a mark for count for its `first` line: one with a
    /// mark of its own and no text after it, and those of a text frame that
    /// hangs on the paragraph.
    pub(crate) fn refs_on<'i>(&self, items: impl Iterator<Item = &'i Item>, first: bool) -> Vec<i64> {
        if self.footnote_ids.is_empty() {
            return Vec::new();
        }
        let mut refs = Vec::new();
        if first {
            let marked: HashSet<i64> = self.logical().filter_map(|item| item.footnote_id).collect();
            refs.extend(self.footnote_ids.iter().filter(|id| !marked.contains(id)));
        }
        refs.extend(refs_in(items));
        refs
    }
}
