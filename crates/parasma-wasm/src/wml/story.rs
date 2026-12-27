//! Stories — a stack of paragraphs and tables laid into a band: a header or
//! footer (§17.10), a note (§17.11), a text box's content (`w:txbxContent`,
//! §20.4.2.38).
//!
//! [`layout_story`] lays the blocks out at the band's width, and
//! [`position_story`] places them in the band from its top, or
//! [`position_part`] as many of them as the band has room for. The hosts put
//! the band where it belongs: `wml::hdr_ftr` in the page's margins, the note
//! band at the foot of the page, `wml::render::layout_text_box` inside its
//! box's inner margins, and `wml::linked` inside those of one linked box after
//! another. A header or footer also places the floats its paragraphs anchor,
//! against the page.

use std::collections::HashMap;

use wasm_bindgen::JsValue;

use ooxml_wml::ext::StyleContext;
use ooxml_wml::types::BlockContent;

use crate::engine::fonts::{FontCache, ThemeFonts};
use crate::wml::content_walk::{flatten_blocks, FlatBlock};
use crate::wml::numbering::{resolve_numbering_marker, ListCounters, NumberingLevelDef};
use crate::wml::page::{BlockCache, PagedLine, PlacedStory, PARA_SENTINEL};
use crate::wml::paragraph::{
    join_border_boxes, layout_paragraph, paragraph_gap, paragraph_gap_parts, space_below,
    ParaPlace, ParagraphCache, ParagraphLayout,
};
use crate::wml::render::layout_inline_text_boxes;
use crate::wml::section::PageGeometry;
use crate::wml::select::{ParaCapture, ParaLocation};
use crate::wml::floating_table::{set_text_around, FloatingTable, Host};
use crate::wml::table::{layout_table, OpenMerges, TableCache};
use crate::wml::table_grid::TableHost;
use crate::wml::text_frame::lift;
use crate::wml::turned::TextFlow;

/// A story laid out at its band's width: its blocks in document order, and
/// the height of the stack they make.
pub(crate) struct StoryCache {
    pub(crate) blocks: Vec<BlockCache>,
    pub(crate) total_height: f64,
}

/// Lay out a story's `blocks` at the band's `width`. Block-level content
/// controls are unwrapped, identically bordered paragraphs share one box
/// (§17.3.1.24), and the text boxes set in its lines are laid out in their
/// frames. A list paragraph draws its marker from the document's
/// lists (`numbering`), as in the body: the document's numbering definitions
/// apply to the contents of each story (§17.2).
///
/// Declared: the story counts its lists afresh, apart from the body's and
/// from every other story's, so each header or footer part, each note and
/// each text box, or chain of linked ones, starts its lists at their start
/// values. The spec names no story for a list's count (§17.9.11 increments it
/// "for each subsequent paragraph of that level"), and Word has not been
/// measured on it.
///
/// `frames_on` is the page of a header or footer, whose framed paragraphs stand
/// in their frames (`wml::text_frame`), and whose floating tables stand where
/// its host sets them ([`StoryCache::set_around_tables`]). `capture` takes the paragraphs of a story
/// that can be selected, a note.
#[allow(clippy::too_many_arguments)] // positional orchestrator args (deferred)
pub(crate) fn layout_story(
    blocks: &[BlockContent],
    font_cache: &FontCache,
    width: f64,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering: &HashMap<(i64, i64), NumberingLevelDef>,
    frames_on: Option<&PageGeometry>,
    mut capture: Option<&mut ParaCapture>,
) -> Result<StoryCache, JsValue> {
    let mut list_counters = ListCounters::default();
    let mut flat = Vec::new();
    flatten_blocks(blocks, &mut flat);
    let mut out_blocks = Vec::new();
    for (i, block) in flat.iter().enumerate() {
        if i > 0 && crate::memory::is_full() {
            break;
        }
        if let Some(cap) = capture.as_deref_mut() {
            cap.location = ParaLocation::Body { sec: cap.location.block().0, block: i };
        }
        match block {
            FlatBlock::Para(p) => {
                let marker = resolve_numbering_marker(p, numbering, &mut list_counters, style_ctx);
                let mut cache = layout_paragraph(
                    font_cache,
                    p,
                    width,
                    marker.as_ref(),
                    style_ctx,
                    default_ppr,
                    default_tab_stop_px,
                    theme_fonts,
                    numbering,
                    &[],
                    &[],
                    None,
                    ParaPlace::Flow,
                    capture.as_deref_mut(),
                )?;
                layout_inline_text_boxes(
                    &mut cache,
                    font_cache,
                    style_ctx,
                    default_ppr,
                    default_tab_stop_px,
                    theme_fonts,
                    numbering,
                )?;
                out_blocks.push(BlockCache::Paragraph(cache));
            }
            FlatBlock::Table(t) => {
                // The body's table layout, at the band's width.
                let cache = layout_table(
                    if frames_on.is_some() { TableHost::Page } else { TableHost::Story },
                    font_cache,
                    t,
                    width,
                    style_ctx,
                    default_ppr,
                    default_tab_stop_px,
                    theme_fonts,
                    numbering,
                    &mut list_counters,
                    capture.as_deref_mut(),
                )?;
                out_blocks.push(BlockCache::Table(cache));
            }
        }
    }
    if let Some(geo) = frames_on {
        lift(&mut out_blocks, width, geo.height_px, font_cache);
    }
    let mut story = StoryCache::of(out_blocks);
    if let Some(geo) = frames_on {
        story.make_room(geo);
    }
    Ok(story)
}

/// What a story's host does with a paragraph that anchors floats: place them
/// (§20.4.2.3), and its text frames (§17.3.1.11), given where the paragraph's
/// top edge and its first line's top are (the `paragraph` and `line` bases,
/// `FrameCtx::para_top`), into the story.
pub(crate) type PlaceAnchors<'a> = &'a mut dyn FnMut(&ParagraphCache, f64, f64, &mut PlacedStory);

/// Where a story is cut between two bands: before line or row `part` of block
/// `block`, the merged cells in `merges` running on over the cut.
#[derive(Clone, Default)]
pub(crate) struct StoryCut {
    block: usize,
    part: usize,
    merges: OpenMerges,
}

/// How far down a band goes that another one follows.
#[derive(Clone, Copy)]
pub(crate) struct BandEnd {
    /// Where its room ends.
    pub(crate) bottom: f64,
    /// Where what is drawn in it is cut off.
    pub(crate) clip: f64,
    /// Whether none of the bands after it has more room.
    pub(crate) roomiest: bool,
}

impl BandEnd {
    /// Whether what has no room in the band stays there all the same, where
    /// nothing stands above it: a line, given by its baseline, that shows in
    /// it, and anything at all where no later band has more room.
    fn keeps(&self, baseline: Option<f64>) -> bool {
        self.roomiest || baseline.is_some_and(|y| y <= self.clip)
    }
}

impl StoryCache {
    /// How much more space than at the top of a band the block after the cut
    /// `at` has below a paragraph `above`. What goes on in mid-block has none of
    /// its own, so it is what `above` leaves.
    pub(crate) fn space_below(&self, above: Option<&ParagraphLayout>, at: &StoryCut) -> f64 {
        match self.blocks.get(at.block) {
            Some(block) if at.part == 0 => block.gap_above(above).total - block.gap_above(None).total,
            _ => space_below(above),
        }
    }

    /// The story of `blocks`, laid out at one width.
    pub(crate) fn of(mut blocks: Vec<BlockCache>) -> Self {
        // The shared boxes decide the paragraphs' border reserves, so the
        // story's height follows.
        join_border_boxes(
            blocks
                .iter_mut()
                .map(|b| match b {
                    BlockCache::Paragraph(pc) => Some(&mut pc.layout),
                    BlockCache::Table(_) => None,
                })
                .collect(),
        );
        let total_height = Self::height_of(&blocks);
        Self {
            blocks,
            total_height,
        }
    }

    /// The height of the stack `blocks` make, by the rule [`position_story`]
    /// places it by. It is summed here rather than taken from placing the blocks
    /// because the two sum in different orders, and a footer's place on the page
    /// is pinned to this order.
    pub(crate) fn height_of(blocks: &[BlockCache]) -> f64 {
        let mut total_height = 0.0;
        let mut prev: Option<&ParagraphLayout> = None;
        for block in blocks {
            match block {
                BlockCache::Paragraph(cache) => {
                    total_height += paragraph_gap(prev, &cache.layout) + cache.frame_room;
                    for li in 0..cache.lines.len() {
                        total_height += cache.room_above(li);
                        total_height += cache.height(li..li + 1).advance;
                    }
                    // Paragraph borders (e.g. the footer's top rule) reserve
                    // their own space and width, which count toward the height.
                    total_height +=
                        cache.layout.border_reserve_top() + cache.layout.border_reserve_bottom();
                    prev = Some(&cache.layout);
                }
                // It takes no room in the text (`wml::floating_table`).
                BlockCache::Table(cache) if cache.floating.is_some() => {}
                BlockCache::Table(cache) => {
                    // A table is whole (no row breaks inside the band), and has
                    // no space of its own.
                    total_height += space_below(prev) + cache.moved.1 + cache.height();
                    prev = None;
                }
            }
        }
        total_height
    }

    /// Give the drawings set in its lines, which are to run by `flow`, the room that
    /// they take there upright, in a text `width` px wide.
    pub(crate) fn keep_drawings_upright(&mut self, flow: TextFlow, width: f64, font_cache: &FontCache) {
        for block in &mut self.blocks {
            if let BlockCache::Paragraph(para) = block {
                para.keep_drawings_upright(flow.turn);
                para.repack(width, font_cache);
            }
        }
        self.total_height = Self::height_of(&self.blocks);
    }

    /// Set the story, a header's or a footer's, around its floating tables, on
    /// the pages `host` stands on.
    pub(crate) fn set_around_tables(&mut self, host: &Host, font_cache: &FontCache) {
        set_text_around(&mut self.blocks, host, font_cache);
        self.total_height = Self::height_of(&self.blocks);
    }

    /// The tables of the story that stand outside its text, each with its place.
    pub(crate) fn floating_tables(&self) -> impl Iterator<Item = (&TableCache, &FloatingTable)> {
        self.blocks.iter().filter_map(|block| match block {
            BlockCache::Table(table) => Some((table, table.floating.as_deref()?)),
            BlockCache::Paragraph(_) => None,
        })
    }

    /// Go on from `cut` in a band `width` wide, for which this is laid out,
    /// where `before`, the same story, was laid out for the band before. The
    /// lines of the paragraph that is cut stay as they were above the cut and
    /// break afresh below it. A table that is cut keeps the columns it has.
    pub(crate) fn carry_on(
        &mut self,
        before: StoryCache,
        cut: &StoryCut,
        width: f64,
        font_cache: &FontCache,
    ) {
        if cut.part == 0 {
            return;
        }
        let Some(cut_block) = before.blocks.into_iter().nth(cut.block) else {
            return;
        };
        match (&mut self.blocks[cut.block], cut_block) {
            (BlockCache::Paragraph(here), BlockCache::Paragraph(before)) => {
                here.repack_below(before, cut.part, width, font_cache);
            }
            (here, table) => *here = table,
        }
    }
}

/// Place a story's blocks in its band from `top` down. The band runs from
/// `inset_left` in from the left of a container `outer_width` wide to
/// `inset_right` in from its right: a page and its margins, or a text box and
/// its inner margins.
///
/// Paragraphs become `PagedLine`s, aligned, indented and justified within the
/// band (§17.3.1.13, §17.3.1.12), with the space between them (§17.3.1.33,
/// less contextual spacing §17.3.1.9) and the first one's space-before at the
/// top. Tables become `PagedTableRow`s, aligned within the band (§17.4.28),
/// and the floats their cells hold are placed at the cells. A table that
/// floats (`wml::floating_table`) is left to the host. A paragraph's own floats are placed by `anchors`, in document order with the cells';
/// a host that passes none draws none. Nothing breaks across a page: a row or
/// line that overruns the band is the host's to clip.
pub(crate) fn position_story(
    cache: &StoryCache,
    top: f64,
    outer_width: f64,
    inset_left: f64,
    inset_right: f64,
    anchors: Option<PlaceAnchors<'_>>,
) -> PlacedStory {
    let whole = StoryCut::default();
    position_part(
        cache,
        &whole,
        None,
        top,
        outer_width,
        inset_left,
        inset_right,
        anchors,
    )
    .0
}

/// How much of a story one band holds.
pub(crate) struct StoryPart {
    /// Whether that is no line and no row.
    pub(crate) is_empty: bool,
    /// Where its last line or row ends, the border below it included.
    pub(crate) bottom: f64,
    /// Where the next band goes on; `None` where the story ends here.
    pub(crate) cut: Option<StoryCut>,
    /// How far down the band had to go for what the cut is above to stand in it.
    pub(crate) needs: f64,
}

/// Place a story as [`position_story`] does, from the cut `from` on, down to
/// where a line or a table row has no room above `end`; to the story's end
/// where there is none. The paragraph that opens the band after a cut above
/// it has its space-before there, and one that is cut has none.
///
/// A line has room by the rule of a page or a column (`LineHeight`), a row
/// with the border below it, and neither is cut. One that has no room and
/// nothing above it moves on only to a band that can show more of it
/// ([`BandEnd::keeps`]).
#[allow(clippy::too_many_arguments)] // positional orchestrator args (deferred)
pub(crate) fn position_part(
    cache: &StoryCache,
    from: &StoryCut,
    end: Option<BandEnd>,
    top: f64,
    outer_width: f64,
    inset_left: f64,
    inset_right: f64,
    anchors: Option<PlaceAnchors<'_>>,
) -> (PlacedStory, StoryPart) {
    let placed = PlacedStory::default();
    let mut band = Band { outer_width, inset_left, inset_right, anchors, placed };
    let part = walk_part(cache, from, end, top, Some(&mut band));
    (band.placed, part)
}

/// What [`position_part`] says of the same part, with nothing placed: for a
/// host that has to try where a story ends.
pub(crate) fn measure_part(cache: &StoryCache, from: &StoryCut, end: Option<BandEnd>, top: f64) -> StoryPart {
    walk_part(cache, from, end, top, None)
}

/// A band from side to side, and what is placed in it.
struct Band<'a> {
    outer_width: f64,
    inset_left: f64,
    inset_right: f64,
    anchors: Option<PlaceAnchors<'a>>,
    placed: PlacedStory,
}

#[cfg(test)]
thread_local! {
    /// How many lines this thread has placed.
    pub(crate) static LINES_PLACED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Band<'_> {
    fn place_line(&mut self, pc: &ParagraphCache, li: usize, baseline_y: f64, ascent: f64, line_height: f64) {
        let (left, right) = (self.inset_left, self.outer_width - self.inset_right);
        let line = PagedLine {
            // A header's page-dependent fields already hold the page's values
            // (`layout_page_hdr_ftr`), so the packed line is final.
            segments: pc.placed_line(li, self.outer_width, left, self.inset_right),
            // None but in a note, or in a text frame of the body.
            para: pc.para_id.unwrap_or(PARA_SENTINEL),
            baseline_y,
            ascent,
            para_shading: None,
            line_height,
            content_left: 0.0,
            content_right: 0.0,
            border_top: None,
            border_bottom: None,
            border_left: None,
            border_right: None,
            bar_tabs: pc.tab_stops.bar_xs(
                left + pc.layout.indent_left_px,
                right - pc.layout.indent_right_px,
                pc.layout.base_rtl,
            ),
            is_first_line: false,
            is_last_line: false,
            turn: Default::default(),
        };
        #[cfg(test)]
        LINES_PLACED.with(|n| n.set(n.get() + 1));
        self.placed.lines.push(line.decorated(&pc.layout, li, pc.lines.len(), left, right));
    }
}

/// The one walk down a story: [`position_part`] in a `band`, [`measure_part`]
/// in none. To place a line is to copy its text, which costs far more than the
/// line's height does; the rows of a table are built either way, since the cells
/// merged over them have a say in their heights.
fn walk_part(cache: &StoryCache, from: &StoryCut, end: Option<BandEnd>, top: f64, mut band: Option<&mut Band<'_>>) -> StoryPart {
    let mut is_empty = true;
    let mut y = top;
    let mut bottom = top;
    let mut prev: Option<&ParagraphLayout> = None;
    for (block, content) in cache.blocks.iter().enumerate().skip(from.block) {
        let first = if block == from.block { from.part } else { 0 };
        match content {
            BlockCache::Paragraph(pc) => {
                if first == 0 {
                    let gap = paragraph_gap_parts(prev, &pc.layout);
                    let edge = y + gap.above_edge;
                    y += gap.total + pc.layout.border_reserve_top();
                    if let Some(Band { anchors: Some(place), placed, .. }) = band.as_deref_mut() {
                        if pc.anchors().next().is_some() {
                            place(pc, edge, y, placed);
                        }
                    }
                    y += pc.frame_room;
                }
                for (li, line) in pc.lines.iter().enumerate().skip(first) {
                    y += pc.room_above(li);
                    let ascent = pc.layout.ascent(line.max_ascent, line.max_descent, line.drawing_extra);
                    let baseline_y = y + ascent;
                    let height = pc.height(li..li + 1);
                    if end.is_some_and(|end| {
                        height.overflows(y, end.bottom)
                            && !(is_empty && end.keeps(Some(baseline_y)))
                    }) {
                        let cut = StoryCut {
                            block,
                            part: li,
                            ..StoryCut::default()
                        };
                        return StoryPart {
                            is_empty,
                            bottom,
                            cut: Some(cut),
                            needs: height.needs_to(y),
                        };
                    }
                    is_empty = false;
                    if let Some(band) = band.as_deref_mut() {
                        band.place_line(pc, li, baseline_y, ascent, height.advance);
                    }
                    y += height.advance;
                    bottom = y;
                }
                y += pc.layout.border_reserve_bottom();
                bottom = y;
                prev = Some(&pc.layout);
            }
            // Its host draws it ([`StoryCache::floating_tables`]).
            BlockCache::Table(table) if table.floating.is_some() => {}
            BlockCache::Table(table) => {
                y += space_below(prev) + table.moved.1;
                prev = None;
                let mut merges = if first == 0 {
                    OpenMerges::default()
                } else {
                    from.merges.clone()
                };
                let mut rows = Vec::with_capacity(table.rows.len() - first);
                let (mut cut, mut row_end) = (None, 0.0);
                for (row_idx, row) in table.rows.iter().enumerate().skip(first) {
                    row_end = y + (merges.height(table, row_idx, y) + table.border_below(row_idx));
                    if end.is_some_and(|end| {
                        row_end > end.bottom
                            && !(is_empty && rows.is_empty() && end.keeps(None))
                    }) {
                        if row_idx > first {
                            for merged in merges.break_at(table, row_idx - 1, y) {
                                merged.put_in(&mut rows, band.as_deref_mut().map(|b| &mut b.placed.floats));
                            }
                            bottom = y + table.border_below(row_idx - 1);
                        }
                        cut = Some(StoryCut {
                            block,
                            part: row_idx,
                            merges,
                        });
                        break;
                    }
                    let x = band.as_ref().map_or(0.0, |b| {
                        b.inset_left + table.moved.0 + table.row_offset(row, b.outer_width - b.inset_left - b.inset_right)
                    });
                    y = table.place_row(
                        row_idx,
                        x,
                        y,
                        &mut merges,
                        &mut rows,
                        band.as_deref_mut().map(|b| &mut b.placed.floats),
                    );
                }
                is_empty &= rows.is_empty();
                if let Some(band) = band.as_deref_mut() {
                    band.placed.rows.append(&mut rows);
                }
                if cut.is_some() {
                    return StoryPart {
                        is_empty,
                        bottom,
                        cut,
                        needs: row_end,
                    };
                }
                bottom = y;
            }
        }
    }
    StoryPart {
        is_empty,
        bottom,
        cut: None,
        needs: bottom,
    }
}
