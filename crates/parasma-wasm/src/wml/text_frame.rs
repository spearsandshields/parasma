//! Text frames (§17.3.1.11 `w:framePr`): paragraphs that stand together in a
//! place of their own, with the text around them or below them.
//!
//! [`FrameProps`] is what the property asks of a paragraph, and the one reading
//! of it. [`lift`] takes the paragraphs of each frame out of the text of their
//! story once they are laid out, and gives the frame to the next paragraph that
//! is in none, which places it as it places its floating objects ("the
//! positioning of the frame [...] shall be calculated relative to the next
//! paragraphs in the document which is itself not part of a text frame"). Its
//! text stays what it was, paragraphs of the story; only its lines stand
//! elsewhere ([`TextFrame::lines`]).
//!
//! MEASURED IN WORD, in compatibility mode 15, by page counts:
//! - `wrap` `around`, `auto`, `tight` and `through`, and none at all, have text
//!   beside the frame, `notBeside` has it below.
//! - `h` without `hRule` is the least height the frame has. The standard takes
//!   `hRule` to be `auto` there, which ignores `h`.
//! - A paragraph with no `y` and no `yAlign`, or with `yAlign="inline"`, stands
//!   in the text like any other, whatever else the property says; a drop cap,
//!   which needs none, was not measured.
//! - Without `w` the frame is as wide as its text.
//! - `vSpace` lies above and below the frame, whether text stands beside it or
//!   not: from the text, the frame stands that much lower.
//! - Text goes below a frame that leaves it too little room beside it. 116 pt
//!   are too little and 128 pt are enough.
//! - A frame in a footer does not make the footer taller, but for one that has
//!   its text below it.
//!
//! Inferred from the counts of two of those documents, not seen: of the rules
//! tried for a frame at the end of a page, the only ones that give both counts
//! - move a frame that stands down its paragraph up, to end at the bottom margin;
//! - leave a frame on its page where its paragraph's first line has no room there.
//!
//! Deviations, declared:
//! - `wrap="none"` has text below the frame, as the standard says. Word runs
//!   the text through it (measured), and neither could be read.
//! - `h` without `hRule`, and a missing `y`, go as in Word, above.
//! - The least room beside a frame is 120 pt, chosen between the two measured.
//!
//! Declared, not measured:
//! - A frame at the end of a page is moved up as far as its paragraph's top edge
//!   and its `vSpace`, and goes to the next page with the paragraph where that is
//!   not enough.
//! - Attributes that say the same make one frame of two adjacent paragraphs,
//!   where the standard compares what is written.
//! - Two frames of one paragraph that text stands beside may cover each other;
//!   that they take no more room than one is measured. Where one of the two has
//!   its text below it, the second stands below the first.
//! - Where no paragraph follows in the story, or a table does, a frame placed
//!   from the text takes its room in the text there.
//! - Paragraphs stay in the text, as if in no frame, in a table cell, a note
//!   and a text box, where one of them anchors a floating object, where the
//!   frame would be taller than its page has room for, and where the frame goes
//!   on in a table next to them, which stays in the text ([`goes_on_in`]).
//! - Empty paragraphs above a frame stay there; a drawing as wide as the text
//!   has them go below it.
//! - What does not fit in a frame of an exact height hangs over its edge.
//! - A page break in a frame does nothing.
//! - A drop cap (`w:dropCap`, §17.18.20) stands at the top of its paragraph's
//!   first line, at the edge of the text, or outside it by its `hSpace` where it
//!   is in the margin, and is as tall as the first line times its `lines`. Any
//!   other place or height the file gives it is not read. The standard says so
//!   of the vertical ones, and its example of one in the margin is placed from
//!   the page at no `x`.
//! - Text stands beside a drop cap however little room it has there.
//! - The letter of a drop cap can hang into the line below those it spans. Its
//!   own line has an exact height, less than the letter's, and the text of such
//!   a line starts at its top here, in a frame or not. Word has it higher, going
//!   by how far it lowers the letters it sets in drop caps (`w:position`).

use ooxml_wml::types::{CTFramePr, STDropCap, STHAnchor, STHeightRule, STVAnchor, STWrap, STXAlign, STYAlign};

use crate::engine::fonts::FontCache;
use crate::engine::units::{parse_twips_signed, pt_to_px, twips_to_px};
use crate::wml::drawing::{Room, WrapInfo, WrapMode, WrapTextSide};
use crate::wml::float::{build_active_float, ActiveFloat, AnchorAlign, AnchorHRelFrom, AnchorPos, AnchorVRelFrom, WRAP_EPS};
use crate::wml::float_resolve::{Anchor, FrameCtx, PageFrame};
use crate::wml::page::{BlockCache, CellBlock, PagedLine};
use crate::wml::paragraph::{ParagraphCache, Space};
use crate::wml::section::{ColumnDef, PageGeometry};
use crate::wml::story::{position_story, StoryCache};

/// The least room text has beside a frame; with less it goes below.
const LEAST_ROOM_PT: f64 = 120.0;

/// How far down Word sets a frame at the top of its paragraph, one twip: `y="0"`
/// would be no place at all. In a header or footer a line that such a frame
/// reaches by no more is clear of it. In the body it is not (measured in Word).
pub(crate) const AT_TOP_PX: f64 = 1.0 / 15.0;

/// Where a paragraph's `w:framePr` puts it, and how text goes with it. Adjacent
/// paragraphs that ask for the same stand in one frame.
#[derive(Clone, PartialEq)]
pub(crate) struct FrameProps {
    /// `None` for one as wide as its text.
    width: Option<f64>,
    /// Its height, and whether that is exact or the least; `None` for one as
    /// tall as its text.
    height: Option<(f64, bool)>,
    x: AnchorPos,
    y: AnchorPos,
    h_from: AnchorHRelFrom,
    v_from: AnchorVRelFrom,
    h_space: f64,
    v_space: f64,
    /// The least room text has beside the frame, px; with less it goes below, as
    /// it always does where this is infinite.
    least: f64,
    /// For a drop cap, how many lines of its paragraph it is as tall as, and
    /// whether it stands in the margin.
    cap: Option<(f64, bool)>,
}

impl FrameProps {
    /// The frame that `layers` ask for: the `w:framePr` of a paragraph's styles
    /// and then its own; `None` where the paragraph stands in the text. Each
    /// attribute inherits on its own, as those of `w:spacing` do: Word writes on
    /// the paragraph what differs from its style. But a place has two spellings,
    /// `x` and `xAlign`, or `y` and `yAlign`, and the last to give either gives
    /// it. `rtl` is the paragraph's direction: an `x` counts "in the direction of
    /// horizontal text flow", from the right in a right-to-left one.
    pub(crate) fn of<'a>(layers: impl Iterator<Item = &'a CTFramePr>, rtl: bool) -> Option<Self> {
        let px = |value: &Option<String>| value.as_deref().and_then(parse_twips_signed).map(twips_to_px);
        let (mut width, mut height, mut rule, mut wrap) = (None, None, None, None);
        let (mut x, mut y, mut h_anchor, mut v_anchor) = ((None, None), (None, None), STHAnchor::Page, STVAnchor::Page);
        let (mut h_space, mut v_space) = (0.0, 0.0);
        let (mut drop_cap, mut lines) = (STDropCap::None, 1);
        for l in layers {
            drop_cap = l.drop_cap.unwrap_or(drop_cap);
            lines = l.lines.unwrap_or(lines);
            width = px(&l.width).or(width);
            height = px(&l.height).or(height);
            rule = l.h_rule.or(rule);
            wrap = l.wrap.or(wrap);
            h_anchor = l.h_anchor.unwrap_or(h_anchor);
            v_anchor = l.v_anchor.unwrap_or(v_anchor);
            h_space = px(&l.h_space).unwrap_or(h_space);
            v_space = px(&l.v_space).unwrap_or(v_space);
            if l.x.is_some() || l.x_align.is_some() {
                x = (l.x_align, px(&l.x));
            }
            if l.y.is_some() || l.y_align.is_some() {
                y = (l.y_align, px(&l.y));
            }
        }
        let size = |size: Option<f64>| size.filter(|&size| size > 0.0);
        let cap = (drop_cap != STDropCap::None).then(|| (lines.max(1) as f64, drop_cap == STDropCap::Margin));
        if cap.is_some() {
            (x, y, h_anchor, v_anchor) = ((None, None), (None, Some(0.0)), STHAnchor::Text, STVAnchor::Text);
            v_space = 0.0;
        }
        Some(Self {
            width: size(width),
            height: size(height)
                .filter(|_| rule != Some(STHeightRule::Auto))
                .map(|h| (h, rule == Some(STHeightRule::Exact))),
            x: match x {
                (Some(align), _) => AnchorPos::Align(match align {
                    STXAlign::Left => AnchorAlign::Left,
                    STXAlign::Center => AnchorAlign::Center,
                    STXAlign::Right => AnchorAlign::Right,
                    STXAlign::Inside => AnchorAlign::Inside,
                    STXAlign::Outside => AnchorAlign::Outside,
                }),
                (None, x) if rtl => AnchorPos::FromEnd(x.unwrap_or(0.0)),
                (None, x) => AnchorPos::Offset(x.unwrap_or(0.0)),
            },
            y: match y {
                (Some(STYAlign::Inline), _) => return None,
                // No alignment is allowed from the text, and one there is ignored.
                (Some(align), _) if v_anchor != STVAnchor::Text => AnchorPos::Align(match align {
                    STYAlign::Center => AnchorAlign::Center,
                    STYAlign::Bottom => AnchorAlign::Bottom,
                    STYAlign::Inside => AnchorAlign::Inside,
                    STYAlign::Outside => AnchorAlign::Outside,
                    STYAlign::Top | STYAlign::Inline => AnchorAlign::Top,
                }),
                (_, y) => AnchorPos::Offset(y?),
            },
            h_from: match h_anchor {
                STHAnchor::Text => AnchorHRelFrom::Column,
                STHAnchor::Margin => AnchorHRelFrom::Margin,
                STHAnchor::Page => AnchorHRelFrom::Page,
            },
            v_from: match v_anchor {
                STVAnchor::Text if cap.is_some() => AnchorVRelFrom::Line,
                STVAnchor::Text => AnchorVRelFrom::Paragraph,
                STVAnchor::Margin => AnchorVRelFrom::Margin,
                STVAnchor::Page => AnchorVRelFrom::Page,
            },
            h_space,
            v_space,
            least: match wrap {
                Some(STWrap::NotBeside | STWrap::None) => f64::INFINITY,
                _ if cap.is_some() => 0.0,
                _ => pt_to_px(LEAST_ROOM_PT),
            },
            cap,
        })
    }
}

/// A frame, and the paragraphs in it, on the paragraph that places it.
pub(crate) struct TextFrame {
    pub(crate) anchor: Anchor,
    story: StoryCache,
    /// For a drop cap, how many lines of its paragraph it is as tall as.
    cap_lines: Option<f64>,
}

impl TextFrame {
    /// The frame's text, its top-left at `(x, y)`.
    pub(crate) fn lines(&self, (x, y): (f64, f64)) -> Vec<PagedLine> {
        position_story(&self.story, y, x + self.anchor.width_px, x, 0.0, None).lines
    }

    /// Of a frame placed from the text, where the room it takes there starts
    /// and ends, below its paragraph's top edge or, for a drop cap, first line.
    fn span(&self) -> Option<(f64, f64)> {
        let wrap = &self.anchor.wrap;
        match self.anchor.pos_v {
            AnchorPos::Offset(y) if !self.anchor.v_relative_from.is_page_fixed() =>
                Some((y - wrap.dist_t, y + self.anchor.height_px + wrap.dist_b)),
            _ => None,
        }
    }

    /// Whether the text after the frame stands beside it or below it; `None`
    /// where it takes its room in the text ([`stand_in`]).
    fn text_beside(&self) -> Option<bool> {
        match self.anchor.wrap.mode {
            WrapMode::Frame { least, .. } => Some(least.is_finite()),
            _ => None,
        }
    }

    /// Move the frame below `other`, an earlier one of its paragraph, if they
    /// overlap and one of them has its text below it.
    fn go_below(&mut self, other: &Self) {
        let (Some((top, bottom)), Some((from, to))) = (self.span(), other.span()) else { return };
        let apart = self.text_beside() == Some(false) || other.text_beside() == Some(false);
        if apart && top < to && bottom > from {
            self.anchor.pos_v = AnchorPos::Offset(to + self.anchor.wrap.dist_t);
            if let WrapMode::Frame { lift, .. } = &mut self.anchor.wrap.mode {
                *lift = 0.0;
            }
        }
    }

    /// Whether one of `lines`, a header's or footer's, runs into the frame, its
    /// place counted from `edge` ([`span`](Self::span)).
    fn covers(&self, lines: &[PagedLine], edge: f64, geo: &PageGeometry) -> bool {
        let Some((top, bottom)) = self.span() else { return false };
        // `inside` and `outside` change sides from page to page.
        [1, 2].into_iter().any(|page_number| {
            let (x, _) = self.anchor.resolve(&FrameCtx {
                page: Some(PageFrame::of(geo, page_number, 0.0, 0.0)),
                col_x_offset: geo.margin_left_px,
                col_width: geo.content_width_px(),
                story_top: 0.0,
                para_top: edge,
                first_line_top: edge,
                content_height: 0.0,
            });
            let beside = |l: &&PagedLine| l.top() + AT_TOP_PX + WRAP_EPS < edge + bottom && l.top() + l.line_height > edge + top;
            lines.iter().filter(beside).flat_map(|l| &l.segments).any(|s| {
                let end = s.x_start + s.items.iter().map(|item| item.width).sum::<f64>();
                !s.items.is_empty() && s.x_start < x + self.anchor.width_px && end > x
            })
        })
    }
}

fn frame_of(block: &BlockCache) -> Option<&FrameProps> {
    match block {
        BlockCache::Paragraph(pc) => pc.layout.frame.as_deref(),
        BlockCache::Table(_) => None,
    }
}

/// Whether the frame of `props` goes on in `next`, a table: its paragraphs ask
/// for that frame too. Without the table the paragraphs before and after it
/// would be two frames in one place, one over the other.
fn goes_on_in(next: Option<&BlockCache>, props: &FrameProps) -> bool {
    let Some(BlockCache::Table(table)) = next else { return false };
    table.rows.iter().flat_map(|row| &row.cells).flat_map(|cell| &cell.blocks)
        .any(|block| matches!(block, CellBlock::Paragraph(pc) if pc.layout.frame.as_deref() == Some(props)))
}

/// Take the framed paragraphs of a story's `blocks`, laid out `width` wide, out
/// of its text, and give each frame to the paragraph that places it. A frame
/// taller than `tallest` stays in the text.
pub(crate) fn lift(blocks: &mut Vec<BlockCache>, width: f64, tallest: f64, fonts: &FontCache) {
    if !blocks.iter().any(|block| frame_of(block).is_some()) {
        return;
    }
    // What the frames so far hang on until there is a paragraph after them.
    let mut waiting = ParagraphCache::blank();
    let mut story = std::mem::take(blocks).into_iter().peekable();
    while let Some(block) = story.next() {
        let props = frame_of(&block).cloned();
        let mut run = vec![block];
        if let Some(props) = props {
            while let Some(same) = story.next_if(|next| frame_of(next) == Some(&props)) {
                run.push(same);
            }
            if !goes_on_in(blocks.last(), &props) && !goes_on_in(story.peek(), &props) {
                if let Some(size) = size(&props, &mut run, width, tallest, fonts) {
                    add(&mut waiting, &props, size, run);
                    continue;
                }
            }
        }
        if !waiting.frames.is_empty() {
            match &mut run[0] {
                BlockCache::Paragraph(pc) => hang(pc, &mut waiting, tallest),
                BlockCache::Table(_) => blocks.push(stand_in(std::mem::replace(&mut waiting, ParagraphCache::blank()))),
            }
        }
        blocks.append(&mut run);
    }
    if !waiting.frames.is_empty() {
        blocks.push(stand_in(waiting));
    }
}

/// The width of the frame that `props` ask for around `paragraphs`, and its
/// height if that is not its text's. The paragraphs are laid out as wide as it
/// is, or left `width` wide if they stay in the text.
fn size(props: &FrameProps, paragraphs: &mut [BlockCache], width: f64, tallest: f64, fonts: &FontCache) -> Option<(f64, Option<f64>)> {
    let mut widest = 0.0_f64;
    for block in paragraphs.iter() {
        if let BlockCache::Paragraph(pc) = block {
            if pc.anchors().next().is_some() {
                return None;
            }
            widest = widest.max(pc.content_px().max);
        }
    }
    let own_width = props.width.unwrap_or(widest.min(width));
    let repack = |paragraphs: &mut [BlockCache], width| for block in paragraphs {
        if let BlockCache::Paragraph(pc) = block {
            pc.repack(width, fonts);
        }
    };
    repack(paragraphs, own_width);
    let text = StoryCache::height_of(paragraphs);
    let height = props.height.map(|(h, exact)| if exact { h } else { h.max(text) });
    if height.unwrap_or(text) > tallest {
        repack(paragraphs, width);
        return None;
    }
    Some((own_width, height))
}

/// Add the frame of `paragraphs` that `props` ask for to those of `host`, with
/// what the paragraphs refer to.
fn add(host: &mut ParagraphCache, props: &FrameProps, (width_px, height): (f64, Option<f64>), mut paragraphs: Vec<BlockCache>) {
    let mut pos_h = props.x.clone();
    if let Some((_, in_margin)) = props.cap {
        if let (true, AnchorPos::Offset(x) | AnchorPos::FromEnd(x)) = (in_margin, &mut pos_h) {
            *x -= width_px + props.h_space;
        }
        // It stands on the first line, below the space above the paragraph.
        if let BlockCache::Paragraph(pc) = &mut paragraphs[0] {
            pc.layout.space_before = Space::Fixed(0.0);
        }
    }
    for block in &paragraphs {
        if let BlockCache::Paragraph(pc) = block {
            host.layout.page_break_before |= pc.layout.page_break_before;
            host.footnote_ids.extend_from_slice(&pc.footnote_ids);
            host.endnote_ids.extend_from_slice(&pc.endnote_ids);
        }
    }
    let story = StoryCache::of(paragraphs);
    let (pos_v, lift) = match props.y {
        AnchorPos::Offset(y) if !props.v_from.is_page_fixed() => (AnchorPos::Offset(y + props.v_space), y.max(0.0)),
        ref y => (y.clone(), 0.0),
    };
    let mut frame = TextFrame {
        anchor: Anchor {
            width_px,
            height_px: height.unwrap_or(story.total_height),
            pos_h,
            pos_v,
            h_relative_from: props.h_from,
            v_relative_from: props.v_from,
            behind_text: false,
            wrap: WrapInfo {
                mode: WrapMode::Frame { least: props.least, lift },
                wrap_text: WrapTextSide::BothSides,
                room: Room::default(),
                dist_t: props.v_space,
                dist_b: props.v_space,
                dist_l: props.h_space,
                dist_r: props.h_space,
            },
            // It stands on its paragraph's first line.
            text_after: usize::MAX,
        },
        story,
        cap_lines: props.cap.map(|(lines, _)| lines),
    };
    host.frames.iter().for_each(|other| frame.go_below(other));
    host.frames.push(frame);
}

/// Give what is `waiting` to `host`, the paragraph after it, whose lines a drop
/// cap is measured in, up to `tallest`.
fn hang(host: &mut ParagraphCache, waiting: &mut ParagraphCache, tallest: f64) {
    host.layout.page_break_before |= std::mem::take(&mut waiting.layout.page_break_before);
    for (own, first) in [(&mut host.footnote_ids, &mut waiting.footnote_ids), (&mut host.endnote_ids, &mut waiting.endnote_ids)] {
        first.append(own);
        std::mem::swap(own, first);
    }
    host.frames = std::mem::take(&mut waiting.frames);
    let line = host.height(0..1).advance;
    for frame in &mut host.frames {
        if let Some(lines) = frame.cap_lines {
            frame.anchor.height_px = (lines * line).min(tallest);
        }
    }
}

/// What frames hang on where no paragraph follows them: a line with nothing in
/// it, as tall as those placed from the text reach.
fn stand_in(mut host: ParagraphCache) -> BlockCache {
    let mut reach = 0.0_f64;
    for frame in &mut host.frames {
        if let Some((_, end)) = frame.span() {
            reach = reach.max(end);
            frame.anchor.wrap.mode = WrapMode::None;
        }
    }
    host.layout.set_exact_height(reach);
    // It goes to the next page before its frames are placed.
    host.layout.keep_lines = true;
    BlockCache::Paragraph(host)
}

/// What the frame of `anchor`, its top-left at `(x, y)`, keeps text out of that
/// stands in `columns`: its box with its spaces, and what is left of a column
/// beside it where that is too narrow for text.
///
/// Declared, not measured: a frame that stands clear of a column to its side
/// keeps nothing out of it, one with its text below it too.
pub(crate) fn exclusion(anchor: &Anchor, (x, y): (f64, f64), columns: &[ColumnDef]) -> Option<ActiveFloat> {
    let wrap = &anchor.wrap;
    let WrapMode::Frame { least, .. } = wrap.mode else { return None };
    let (left, right) = (x - wrap.dist_l, x + anchor.width_px + wrap.dist_r);
    let (mut from, mut to) = (left, right);
    for column in columns {
        let (start, end) = (column.x_offset_px, column.x_offset_px + column.width_px);
        if left < end && right > start {
            if left - start < least {
                from = from.min(start - 1.0);
            }
            if end - right < least {
                to = to.max(end + 1.0);
            }
        }
    }
    build_active_float(wrap, from + wrap.dist_l, y, to - from - wrap.dist_l - wrap.dist_r, anchor.height_px, from, to)
}

impl StoryCache {
    /// Make room in a header or footer of a page of `geo` above each paragraph
    /// whose frames have its text below them.
    ///
    /// Declared: the text of a header or footer does not wrap around a frame.
    /// Where it would run into one, it goes below it. The rows of its tables,
    /// and the text of other frames, are not looked at.
    pub(crate) fn make_room(&mut self, geo: &PageGeometry) {
        let hosts: Vec<usize> = (0..self.blocks.len())
            .filter(|&i| matches!(&self.blocks[i], BlockCache::Paragraph(pc) if !pc.frames.is_empty()))
            .collect();
        // Each pass moves text down, which can bring other text to a frame.
        for _ in 0..hosts.len() {
            let mut at = Vec::new();
            let lines = position_story(self, 0.0, geo.width_px, geo.margin_left_px, geo.margin_right_px, Some(&mut |pc, edge, first_line, _| {
                if !pc.frames.is_empty() {
                    at.push((edge, first_line));
                }
            })).lines;
            let mut moved = false;
            for (&i, &(edge, first_line)) in hosts.iter().zip(&at) {
                let BlockCache::Paragraph(pc) = &mut self.blocks[i] else { continue };
                let below = pc.frames.iter()
                    .map(|frame| (frame, if frame.cap_lines.is_some() { first_line } else { edge }))
                    .filter(|&(frame, from)| frame.text_beside().is_some_and(|beside| !beside || frame.covers(&lines, from, geo)))
                    .filter_map(|(frame, from)| frame.span().map(|(_, end)| from + end - first_line))
                    .fold(pc.frame_room, f64::max);
                moved |= below > pc.frame_room;
                pc.frame_room = below;
            }
            if !moved {
                break;
            }
        }
        self.total_height = StoryCache::height_of(&self.blocks);
    }
}
