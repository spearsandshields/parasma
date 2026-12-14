//! Stories — a stack of paragraphs and tables laid into a band: a header or
//! footer (§17.10), a note (§17.11), a text box's content (`w:txbxContent`,
//! §20.4.2.38).
//!
//! [`layout_story`] lays the blocks out at the band's width, and
//! [`position_story`] places them in the band from its top. The hosts put
//! the band where it belongs: `wml::hdr_ftr` in the page's margins, the note
//! band at the foot of the page, `wml::render::layout_text_box` inside its
//! box's inner margins. A header or footer also places the floats its
//! paragraphs anchor, against the page.

use std::collections::HashMap;

use wasm_bindgen::JsValue;

use ooxml_wml::ext::StyleContext;
use ooxml_wml::types::{BlockContent, STJc};

use crate::engine::fonts::{FontCache, ThemeFonts};
use crate::wml::content_walk::{flatten_blocks, FlatBlock};
use crate::wml::linebreak::{justify_line, BreakAfter, Item};
use crate::wml::numbering::{resolve_numbering_marker, ListCounters, NumberingLevelDef};
use crate::wml::page::{BlockCache, PagedLine, PlacedStory, StoryFloats, PARA_SENTINEL};
use crate::wml::paragraph::{
    gap_prev, join_border_boxes, layout_paragraph, paragraph_gap, paragraph_gap_parts, ParagraphCache,
    ParaPlace, ParagraphLayout,
};
use crate::wml::render::layout_inline_text_boxes;
use crate::wml::table::{layout_table, OpenMerges};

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
/// each text box starts its lists at their start values. The spec names no
/// story for a list's count (§17.9.11 increments it "for each subsequent
/// paragraph of that level"), and Word has not been measured on it.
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
) -> Result<StoryCache, JsValue> {
    let mut list_counters = ListCounters::default();
    let mut flat = Vec::new();
    flatten_blocks(blocks, &mut flat);
    let mut out_blocks = Vec::new();
    for block in &flat {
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
                    &[],
                    &[],
                    None,
                    ParaPlace::Flow,
                    None,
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
                    font_cache,
                    t,
                    width,
                    style_ctx,
                    default_ppr,
                    default_tab_stop_px,
                    theme_fonts,
                    numbering,
                    &mut list_counters,
                    None,
                )?;
                out_blocks.push(BlockCache::Table(cache));
            }
        }
    }
    // The shared boxes decide the paragraphs' border reserves, so the
    // story's height follows.
    join_border_boxes(
        out_blocks
            .iter_mut()
            .map(|b| match b {
                BlockCache::Paragraph(pc) => Some(&mut pc.layout),
                BlockCache::Table(_) => None,
            })
            .collect(),
    );
    // The stack's height, by the rule `position_story` places it by. It is
    // summed here rather than taken from placing the blocks because the two
    // sum in different orders, and a footer's place on the page is pinned to
    // this order.
    let mut total_height = 0.0;
    let mut prev_after: f64 = 0.0;
    // The previous paragraph's style and contextual-spacing flag; none after a table.
    let mut prev: Option<(Option<String>, bool)> = None;
    for block in &out_blocks {
        match block {
            BlockCache::Paragraph(cache) => {
                let gap_from = prev
                    .as_ref()
                    .map_or((None, false), |(id, flag)| (id.as_deref(), *flag));
                total_height +=
                    paragraph_gap(Some((gap_from.0, gap_from.1, prev_after)), &cache.layout);
                for line in &cache.lines {
                    total_height += cache.layout.line_height(
                        line.max_font_pt,
                        line.max_ascent + line.max_descent,
                        line.max_image_height,
                    );
                }
                // Paragraph borders (e.g. the footer's top rule) reserve their
                // own space and width, which count toward the height.
                total_height +=
                    cache.layout.border_reserve_top() + cache.layout.border_reserve_bottom();
                prev_after = cache.layout.space_after_px;
                prev = Some((
                    cache.layout.style_id.clone(),
                    cache.layout.contextual_spacing,
                ));
            }
            BlockCache::Table(cache) => {
                // A table adds its rows (none breaks inside the band); the
                // after-spacing carry resets, a table having none of its own.
                total_height += prev_after + cache.rows.iter().map(|r| r.height_px).sum::<f64>();
                prev_after = 0.0;
                prev = None;
            }
        }
    }
    Ok(StoryCache {
        blocks: out_blocks,
        total_height,
    })
}

/// What a story's host does with a paragraph that anchors floats: place them
/// (§20.4.2.3), given where the paragraph's top edge and its first line's
/// top are (the `paragraph` and `line` bases, `FrameCtx::para_top`), into the
/// story's floats.
pub(crate) type PlaceAnchors<'a> = &'a mut dyn FnMut(&ParagraphCache, f64, f64, &mut StoryFloats);

/// Place a story's blocks in its band from `top` down. The band runs from
/// `inset_left` in from the left of a container `outer_width` wide to
/// `inset_right` in from its right: a page and its margins, or a text box and
/// its inner margins.
///
/// Paragraphs become `PagedLine`s, aligned, indented and justified within the
/// band (§17.3.1.13, §17.3.1.12), with the space between them (§17.3.1.33,
/// less contextual spacing §17.3.1.9) and the first one's space-before at the
/// top. Tables become `PagedTableRow`s, aligned within the band (§17.4.28),
/// and the floats their cells hold are placed at the cells. A paragraph's
/// own floats are placed by `anchors`, in document order with the cells';
/// a host that passes none draws none. Nothing breaks across a page: a row or
/// line that overruns the band is the host's to clip.
pub(crate) fn position_story(
    cache: &StoryCache,
    top: f64,
    outer_width: f64,
    inset_left: f64,
    inset_right: f64,
    mut anchors: Option<PlaceAnchors<'_>>,
) -> PlacedStory {
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    let mut floats = StoryFloats::default();
    let mut y = top;
    let mut prev_after: f64 = 0.0;
    let mut prev: Option<&ParagraphLayout> = None;
    let band_width = outer_width - inset_left - inset_right;
    for block in &cache.blocks {
        match block {
            BlockCache::Paragraph(pc) => {
                let gap = paragraph_gap_parts(Some(gap_prev(prev, prev_after)), &pc.layout);
                let edge = y + gap.above_edge;
                y += gap.total + pc.layout.border_reserve_top();
                if let Some(place) = anchors.as_mut() {
                    if !pc.anchored_images.is_empty() || !pc.anchored_text_boxes.is_empty() {
                        place(pc, edge, y, &mut floats);
                    }
                }
                let n = pc.lines.len();
                for (li, line) in pc.lines.iter().enumerate() {
                    let indent = if li == 0 {
                        pc.layout.indent_first_line_px
                    } else {
                        0.0
                    };
                    let baseline_y = y + line.max_ascent;
                    // A header's page-dependent fields already hold the
                    // page's values (`layout_page_hdr_ftr`), so the packed line
                    // is final.
                    let mut items: Vec<Item> = line.items.clone();
                    // Justified lines stretch to the band, as in the body: all
                    // but a paragraph's last line and one ending in a page or
                    // column break.
                    let last = li + 1 == pc.lines.len()
                        || matches!(
                            line.ends_with,
                            BreakAfter::PageBreak | BreakAfter::ColumnBreak
                        );
                    if pc.layout.alignment == STJc::Both && !last {
                        let avail =
                            pc.layout
                                .available_width(outer_width, inset_left, inset_right, indent);
                        justify_line(&mut items, avail);
                    }
                    let line_w: f64 = items.iter().map(|i| i.width).sum();
                    let x_start =
                        pc.layout
                            .x_start(outer_width, inset_left, inset_right, line_w, indent);
                    let lh = pc.layout.line_height(
                        line.max_font_pt,
                        line.max_ascent + line.max_descent,
                        line.max_image_height,
                    );
                    lines.push(
                        PagedLine {
                            segments: PagedLine::single(items, x_start),
                            para: PARA_SENTINEL,
                            baseline_y,
                            ascent: line.max_ascent,
                            para_shading: None,
                            line_height: lh,
                            content_left: 0.0,
                            content_right: 0.0,
                            border_top: None,
                            border_bottom: None,
                            border_left: None,
                            border_right: None,
                            bar_tabs: pc.tab_stops.bar_xs(
                                inset_left + pc.layout.indent_left_px,
                                outer_width - inset_right - pc.layout.indent_right_px,
                                pc.layout.base_rtl,
                            ),
                            is_first_line: false,
                            is_last_line: false,
                        }
                        .decorated(
                            &pc.layout,
                            li,
                            n,
                            inset_left,
                            outer_width - inset_right,
                        ),
                    );
                    y += lh;
                }
                y += pc.layout.border_reserve_bottom();
                prev_after = pc.layout.space_after_px;
                prev = Some(&pc.layout);
            }
            BlockCache::Table(table) => {
                y += prev_after;
                prev_after = 0.0;
                prev = None;
                let (mut merges, mut placed) = (OpenMerges::default(), Vec::with_capacity(table.rows.len()));
                for (row_idx, row) in table.rows.iter().enumerate() {
                    let x = inset_left + table.row_offset(row, band_width);
                    y = table.place_row(row_idx, x, y, &mut merges, &mut placed, Some(&mut floats));
                }
                rows.append(&mut placed);
            }
        }
    }
    PlacedStory { lines, rows, floats }
}
