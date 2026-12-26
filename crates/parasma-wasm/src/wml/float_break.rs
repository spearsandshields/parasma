//! Where a paragraph breaks off for its floating objects.
//!
//! An object that text wraps around and that is placed from its paragraph stands
//! in the column of the line that anchors it. [`Arrival::part`] says what of a
//! paragraph stands in the column it has reached. It is the one place that
//! decides it, for a picture and any other object alike: `run_layout` asks it
//! before it places a line or an object of the paragraph there, and for every
//! paragraph that a heading is kept with (§17.3.1.15).
//!
//! MEASURED IN WORD, in compatibility modes 12 and 15: a line whose object has
//! no room starts the next column, or the next page after the last one, and
//! takes the object and the rest of the paragraph along. The lines above it stay.
//! At the top of a page there is nowhere to go, and it stays too. What "no room"
//! is depends on the mode: the object's own, from mode 15 on ([`Anchor::depth`]);
//! before that, its line's, next to the object where [`Anchor::resolve_held`] has
//! it.
//!
//! MEASURED IN WORD, in mode 15, by page counts, for a shape and a legacy (VML)
//! text box alike: an object that stays so without room of its own is lifted to
//! end at the bottom margin, and the text after its line wraps around it there.
//! A box as wide as the column moved the page's last lines on, and a narrow one
//! did not; lifted to the edge of the paper, the wide one would not have either.
//! Its offset from the paragraph (§20.4.2.11, Part 4 §19.1.2.19) is not kept.
//! Measured the same way, for a shape: the same holds at the top of either
//! column; the lifted object keeps its place across (§20.4.3.4); one tall enough
//! to reach up beside its own line has that line wrap around it too, as any line
//! does where its first word has room beside the object, and where none is left
//! leaves the line where it is, at the top, under the object, and only the lines
//! after it wrap around it, those of its own paragraph too; and one taller than
//! the body, which no bottom margin can hold, is not lifted: it stands where
//! [`Anchor::resolve_held`] has it.
//!
//! Declared, not measured:
//! - a text frame (`wml::text_frame`) goes as such an object does, on its
//!   paragraph's first line, so it takes the whole paragraph along. But it stays
//!   where only that line has no room, and the paragraph starts the next page
//!   without it (inferred from page counts, `wml::text_frame`);
//! - widow control (§17.3.1.44) and keepLines (§17.3.1.14) count for this break
//!   as for any other and can take more lines along (the measured paragraphs had
//!   neither), but not from the top of a page;
//! - what goes on measures from the top of its new column, as if the paragraph
//!   started there;
//! - the other objects, placed from the page or with no text wrapped around them,
//!   stay where the paragraph starts, whatever line anchors them;
//! - an object stays with one that an earlier line anchors and that leaves the
//!   text no room on a page of its own.
//!
//! DEVIATION, declared: where none of a paragraph's lines has room, and no object
//! that goes along with one, the text starts the next page by itself. The other
//! objects stay on the page before, where its text ends. Word places a paragraph's
//! objects from the next page's body top then (measured with ones that text wraps
//! around).

use crate::engine::fonts::FontCache;
use crate::wml::float::{build_active_float, clear_below_floats, first_word_room, pack_lines_around_floats, ActiveFloat, AnchorVRelFrom, WRAP_EPS};
use crate::wml::float_resolve::{Anchor, FrameCtx};
use crate::wml::linebreak::{BreakAfter, Item};
use crate::wml::note_area::Foot;
use crate::wml::paragraph::ParagraphCache;
use crate::wml::section::ColumnDef;
use crate::wml::text_frame::exclusion;
use crate::{AnchorKind, FloatId};

/// One of a paragraph's floating objects, as it stands while the paragraph does.
pub(crate) struct Standing<'a> {
    pub(crate) id: FloatId,
    pub(crate) anchor: &'a Anchor,
    /// Its frame's top-left on the page.
    pub(crate) at: (f64, f64),
    /// What it keeps text out of, if text wraps around it and it is not on the
    /// page already.
    pub(crate) exclusion: Option<ActiveFloat>,
    /// Whether it has one place on the page though its paragraph gives it that:
    /// it was lifted to the edge of the paper (`Anchor::resolve_held`), or it is
    /// a text frame that reaches into another column, which it keeps clear too.
    held: bool,
    /// Whether it was lifted over text above its paragraph. That text wraps
    /// around it too (measured in Word), so the page has to be laid out again
    /// with the object on it from the start.
    pub(crate) over_text: bool,
}

impl Standing<'_> {
    /// Whether text wraps around it in one place on the page, wherever its
    /// paragraph stands there: it is placed from the page, or held in its place.
    /// Text above its paragraph then wraps around it too.
    pub(crate) fn page_fixed(&self) -> bool {
        self.anchor.page_fixed() || self.held
    }
}

/// What of a paragraph stands in the column it has reached.
pub(crate) struct Part<'a> {
    /// Its floating objects. None where nothing of the paragraph is here.
    pub(crate) objects: Vec<Standing<'a>>,
    /// Where the paragraph breaks off, if an object does not stand here.
    /// Without one it runs on by itself, over as many pages as it needs.
    pub(crate) cut: Option<Cut>,
}

/// The break before a line whose object stands in a later column.
pub(crate) struct Cut {
    /// How many lines stand above it. None: nothing of the paragraph is here.
    pub(crate) lines: usize,
    /// Whether those are packed anew, and not the paragraph's own.
    pub(crate) packed: bool,
    /// The objects that go on.
    pub(crate) going: Vec<FloatId>,
}

/// What is left of a paragraph that broke off for an object.
#[derive(Clone, Copy)]
pub(crate) struct Rest {
    /// The first of its items that is not in an earlier column.
    pub(crate) from: usize,
    /// How many of the objects that stand where their line does are still to be
    /// placed: the last ones in the text.
    pub(crate) objects: usize,
}

/// A paragraph, or what is left of one, at a place in a column.
pub(crate) struct Arrival<'a, 'p> {
    pub(crate) cache: &'a ParagraphCache,
    pub(crate) section_idx: usize,
    pub(crate) block_idx: usize,
    /// Not all of it: what earlier columns left.
    pub(crate) rest: Option<Rest>,
    /// Where the text above it ends. Zero at the top of a page.
    pub(crate) above: f64,
    pub(crate) frame: FrameCtx,
    /// Where its text starts. That is the frame's first line, unless empty
    /// paragraphs above it went below an object and it goes on under them.
    pub(crate) text_top: f64,
    pub(crate) page_w: f64,
    /// The page's columns.
    pub(crate) columns: &'p [ColumnDef],
    /// The height of the page's body now, which the objects have for their room,
    /// and with the notes on the page the lines packed around floats; the
    /// paragraph's own lines have `frame`'s. Declared, not measured: an object
    /// can stand over the notes.
    pub(crate) foot: Foot<'p>,
    pub(crate) floats: &'p [ActiveFloat],
    /// The objects that are on the page from its start.
    pub(crate) drawn: &'p [FloatId],
    /// Whether columns of unequal width have every paragraph packed anew.
    pub(crate) repack: bool,
    pub(crate) fonts: &'p FontCache,
}

/// The lines that have room in a column.
struct Lines {
    /// The item that starts each of them, and then the one that starts the next.
    starts: Vec<usize>,
    /// How many lines the text has, here and after.
    of: usize,
    /// What ends the last one here.
    ends_with: BreakAfter,
    packed: bool,
}

impl Lines {
    /// How many there are.
    fn here(&self) -> usize {
        self.starts.len() - 1
    }

    /// The line that holds `item`, if it is here. The last line of the text holds
    /// what stands at the end of it.
    fn holding(&self, item: usize) -> Option<usize> {
        (0..self.here()).find(|&line| item < self.starts[line + 1] || line + 1 == self.of)
    }

    /// Whether a break character ends the column after the last line so far.
    fn end_column(&self) -> bool {
        matches!(self.ends_with, BreakAfter::PageBreak | BreakAfter::ColumnBreak)
    }
}

impl<'a> Arrival<'a, '_> {
    /// The left and right edge of the paragraph's text.
    pub(crate) fn edges(&self) -> (f64, f64) {
        let right_of_column = self.page_w - self.frame.col_x_offset - self.frame.col_width;
        (self.frame.col_x_offset + self.cache.layout.indent_left_px,
            self.page_w - right_of_column - self.cache.layout.indent_right_px)
    }

    /// What of the paragraph stands here. `in_vain` says of an object lifted
    /// over text above that laying the page out again does not help.
    pub(crate) fn part(&self, in_vain: impl Fn(&Standing) -> bool) -> Part<'a> {
        let mut objects: Vec<Standing<'a>> = self.cache.anchors().enumerate()
            .map(|(i, anchor)| self.standing(i, anchor, anchor.resolve_held(&self.frame))).collect();
        // Those that stand where their line does, in the order of the text.
        let mut order: Vec<(usize, usize)> = Vec::new();
        if objects.iter().any(|o| o.anchor.follows_line()) {
            let item_after = self.cache.item_after();
            order.extend(objects.iter().enumerate()
                .filter(|(_, o)| o.anchor.follows_line())
                .map(|(i, o)| (item_after(o.anchor), i)));
        }
        order.sort_by_key(|&(item, _)| item);
        if let Some(rest) = self.rest {
            order.drain(..order.len() - rest.objects);
        }
        let cut = self.cut(&mut objects, &order, in_vain);
        let nothing_here = cut.as_ref().is_some_and(|c| c.lines == 0);
        let others_stand = self.rest.is_none() && !nothing_here;
        let mut stands: Vec<bool> = objects.iter().map(|o| !o.anchor.follows_line() && others_stand).collect();
        // Those that go on are the last ones in the text.
        let staying = order.len() - cut.as_ref().map_or(0, |c| c.going.len());
        order[..staying].iter().for_each(|&(_, i)| stands[i] = true);
        let objects = objects.into_iter().zip(stands).filter_map(|(object, stands)| stands.then_some(object)).collect();
        Part { objects, cut }
    }

    /// Where the paragraph breaks off, if one of the `objects` does not stand
    /// here, and where those stand whose line has nowhere to go. `order` has the
    /// item that each one that could go on stands before, and its index.
    fn cut(&self, objects: &mut [Standing<'a>], order: &[(usize, usize)], in_vain: impl Fn(&Standing) -> bool) -> Option<Cut> {
        let no_room = |o: &Standing| {
            // A drop cap stands on the first line.
            let on_line = o.anchor.is_frame() && o.anchor.v_relative_from == AnchorVRelFrom::Line;
            let from = if on_line { self.frame.first_line_top } else { self.frame.para_top };
            o.over_text && in_vain(o) || o.anchor.depth().is_some_and(|depth| from + depth > self.foot.room)
        };
        // How many of them stay whatever room there is: those of a line that has
        // nowhere to go.
        let mut held = 0;
        loop {
            // What text wraps around with the first `n` of them here, and the
            // lines then.
            let floats = |n: usize| -> Vec<ActiveFloat> {
                let placed = (0..objects.len()).filter(|&i| self.rest.is_none() && !objects[i].anchor.follows_line())
                    .chain(order[..n].iter().map(|&(_, i)| i));
                self.floats.iter().cloned().chain(placed.filter_map(|i| objects[i].exclusion.clone())).collect()
            };
            let lines = |n: usize| self.lines(&floats(n));
            let stand = |n: usize| {
                let here = lines(n);
                order[held.min(n)..n].iter().all(|&(item, i)| !no_room(&objects[i])
                    && (objects[i].anchor.is_frame() || here.holding(item).is_some()))
            };
            // Each try breaks the text anew, so they are doubled and then halved,
            // not counted up. The fewer objects stand, the more room the text has.
            let mut reach = 1;
            while held + reach <= order.len() && stand(held + reach) { reach *= 2; }
            let between: Vec<usize> = (held + reach / 2 + 1..(held + reach).min(order.len() + 1)).collect();
            let standing = held + reach / 2 + between.partition_point(|&n| stand(n));
            if standing == order.len() { return None; }
            let mut n = standing;
            let cut = loop {
                // Those at one place in the text go together.
                n = order[..n].partition_point(|&(item, _)| item < order[n].0);
                let here = lines(n);
                let line = self.break_line(&here, order[n].0);
                // One that stands by itself goes where its line does.
                if n > 0 && order[n - 1].0 >= here.starts[line] { n -= 1; continue; }
                break Cut {
                    lines: if here.starts[line] == here.starts[0] { 0 } else { line },
                    packed: here.packed,
                    going: order[n..].iter().map(|&(_, i)| objects[i].id).collect(),
                };
            };
            if cut.lines > 0 || self.above > 0.0 { return Some(cut); }
            // Its line is the first in the column and stays. Without room, and
            // no taller than the body, the object is lifted to end at the
            // bottom margin. The line wraps around it as around any float. Where
            // that would take the line below it, to the margin or past it, no
            // room being left beside it, the line stays where it is, under the
            // object, which keeps text out of the lines below it only.
            let i = order[standing].1;
            let Standing { anchor, at: (x, y), .. } = objects[i];
            if no_room(&objects[i]) && anchor.reach() <= self.foot.room {
                let mut lifted = self.standing(i, anchor, (x, y.min(self.frame.story_top + self.foot.room - anchor.reach())));
                let mut around = floats(standing);
                let top = self.first_top(&around, f64::INFINITY);
                around.extend(lifted.exclusion.clone());
                if self.first_top(&around, f64::INFINITY) > top {
                    let end = self.frame.story_top + top + self.cache.height(0..1).advance;
                    lifted.exclusion = lifted.exclusion.map(|af| af.below(end));
                }
                objects[i] = lifted;
            }
            held = standing + 1;
        }
    }

    /// The first line that goes on when the object before `item` does: the one
    /// that holds it, or an earlier one that the paragraph's own rules take along.
    fn break_line(&self, lines: &Lines, item: usize) -> usize {
        let layout = &self.cache.layout;
        let own = lines.holding(item).unwrap_or(lines.here());
        let after_break = own == lines.here() && lines.end_column();
        let along = if layout.keep_lines {
            0
        } else if layout.widow_control && !after_break {
            let widow = own > 0 && own + 1 == lines.of;
            let line = if widow { own - 1 } else { own };
            if line == 1 && self.rest.is_none() { 0 } else { line }
        } else {
            own
        };
        if along > 0 || self.above > 0.0 { along } else { own }
    }

    fn id(&self, i: usize) -> FloatId {
        let frames = self.cache.anchored_images.len() + self.cache.anchored_text_boxes.len();
        let (kind, first) = match self.cache.anchored_images.len() {
            pictures if i < pictures => (AnchorKind::Image, 0),
            pictures if i < frames => (AnchorKind::TextBox, pictures),
            _ => (AnchorKind::Frame, frames),
        };
        let within_idx = i - first;
        FloatId { section_idx: self.section_idx, block_idx: self.block_idx, kind, within_idx }
    }

    /// The paragraph's floating object `i`, `anchor`, with its frame's top-left
    /// at `at`. A `TopAndBottom` one blocks the text from edge to edge of the
    /// paragraph.
    fn standing(&self, i: usize, anchor: &'a Anchor, at: (f64, f64)) -> Standing<'a> {
        let (left, right) = self.edges();
        let paper = self.frame.page.map_or(f64::INFINITY, |p| p.height);
        let id = self.id(i);
        let (x, y, w, h) = anchor.wrap_box(at.0, at.1);
        let exclusion = if anchor.is_frame() {
            exclusion(anchor, at, self.columns)
        } else {
            build_active_float(&anchor.wrap, x, y, w, h, left, right)
        };
        let across = anchor.is_frame() && self.columns.iter().any(|c| c.x_offset_px != self.frame.col_x_offset
            && exclusion.as_ref().is_some_and(|af| af.reaches(c.x_offset_px, c.x_offset_px + c.width_px)));
        let exclusion = exclusion.filter(|_| !self.drawn.contains(&id));
        let lifted = anchor.follows_line() && y + h > paper - WRAP_EPS;
        let over_text = lifted && self.above > 0.0
            && exclusion.as_ref().is_some_and(|af| af.top() < self.frame.story_top + self.above);
        Standing { id, anchor, at, exclusion, held: lifted || across, over_text }
    }

    /// How far below the body's top the paragraph's first line stands around
    /// `floats`: below each one that leaves its first word no room beside it,
    /// unless that ends more than `room` down.
    fn first_top(&self, floats: &[ActiveFloat], room: f64) -> f64 {
        let (left, right) = self.edges();
        let from = self.rest.map_or(0, |r| r.from);
        let mut y = self.text_top;
        clear_below_floats(floats, &mut y, self.frame.story_top, self.cache.height(0..1), left, right,
            first_word_room(self.cache.logical().skip(from)), room, true);
        y
    }

    /// The lines of the paragraph's text that have room here around `floats`,
    /// broken and measured as `run_layout` places them: the paragraph's own
    /// where no float is beside them, else packed anew.
    fn lines(&self, floats: &[ActiveFloat]) -> Lines {
        let Self { cache, fonts, .. } = self;
        let layout = &cache.layout;
        let top = self.frame.story_top;
        let from = self.rest.map_or(0, |r| r.from);
        let mut y = self.text_top;
        let height = cache.height(0..cache.lines.len()).advance + layout.border_reserve_bottom();
        let packed = self.rest.is_some() || self.repack || floats.iter().any(|f| f.overlaps_band(top + y, top + y + height));
        let mut lines = Lines { starts: vec![from], of: cache.lines.len(), ends_with: BreakAfter::Allowed, packed };
        // The notes the lines above bring are on the page for the lines below.
        let mut notes = self.foot.notes.clone();
        let book = self.foot.book;
        if !packed {
            for (i, line) in cache.lines.iter().enumerate() {
                if cache.breaks_before(i, y, notes.foot(book, self.frame.content_height)) { break; }
                let height = cache.height(i..i + 1);
                notes.take(book, &cache.refs_of(i..i + 1), height, y, self.frame.content_height);
                y += height.advance;
                lines.starts.push(lines.starts[i] + line.consumed());
                lines.ends_with = line.ends_with;
                if lines.end_column() { break; }
            }
            return lines;
        }
        let items: Vec<Item> = cache.logical().skip(from).cloned().collect();
        let first = cache.height(0..1);
        let (left, right) = self.edges();
        y = self.first_top(floats, notes.room(self.foot.room));
        if items.is_empty() {
            if !self.foot.is_overrun(first, y, &cache.refs_of(0..1)) { lines.starts.push(from); }
            return lines;
        }
        let indent = if from == 0 { layout.indent_first_line_px } else { 0.0 };
        let wrapped = pack_lines_around_floats(
            items, floats, left, right, indent, first, top + y, layout.alignment,
            layout.base_rtl, fonts, &cache.tab_stops);
        lines.of = wrapped.len();
        for (i, line) in wrapped.iter().enumerate() {
            let height = line.height(layout);
            let refs = cache.refs_on(line.segments.iter().flat_map(|s| &s.items), from == 0 && i == 0);
            if notes.foot(book, self.foot.room).is_overrun(layout.over_border(height, i + 1 == wrapped.len()), y, std::slice::from_ref(&refs)) { break; }
            notes.take(book, &[refs], height, y, self.foot.room);
            y += height.advance;
            lines.starts.push(from + line.items_end);
            lines.ends_with = line.ends_with;
            if lines.end_column() { break; }
        }
        lines
    }
}
