//! Balanced columns: what a section's last page holds, shared out over its
//! columns (§17.6.4), as Word does where the next section starts below them on
//! the same page (a `continuous` break, §17.18.77).
//!
//! The page loop has filled the columns one after another by then. The text is
//! laid out again in shorter columns, so what goes in here is what the page
//! holds ([`held`]): the blocks that start on it, and before them what is left
//! of one that runs on from the page before.

use wasm_bindgen::JsValue;

use ooxml_wml::types::STJc;

use crate::engine::fonts::FontCache;
use crate::wml::linebreak::{justify_line, pack_lines, Item, LayoutLine};
use crate::wml::page::{
    BlockCache, PageElement, PageLayout, PagedLine, StoryFloats, PARA_SENTINEL,
};
use crate::wml::paragraph::{
    gap_prev, paragraph_gap_parts, PageStart, ParagraphCache, ParagraphLayout,
};
use crate::wml::section::ColumnDef;
use crate::wml::table::{OpenMerges, TableCache};
use crate::ResumeAt;

/// The columns of the page, as the loop left it: what decides how its first
/// piece starts.
pub(crate) struct PageTop {
    /// Whether the section before ends on the page, above the columns
    /// (§17.6.22).
    pub(crate) below_band: bool,
    /// The height of the columns when they are full.
    pub(crate) room: f64,
    /// `w:suppressTopSpacing` (§17.15.3.1).
    pub(crate) suppress_spacing: bool,
}

/// A paragraph or a table, or what is left of one on the page.
pub(crate) struct Piece<'a> {
    text: Text<'a>,
    /// The space above it, past the space after the piece before it. At the
    /// top of a column there is none, but for the page's first piece, whose
    /// space is what the page has above it.
    before: f64,
    /// How much of that lies inside the paragraph's own box, below its top edge
    /// (`ParagraphGap::above_edge`).
    inside: f64,
}

enum Text<'a> {
    /// The lines of `cache` from `from` on, or `left`, packed again from the
    /// items the page before left. `floats` is whether the paragraph's floats
    /// are this page's.
    Lines {
        cache: &'a ParagraphCache,
        from: usize,
        left: Option<Vec<LayoutLine>>,
        floats: bool,
    },
    /// The rows of `table` from `from` on, in the merged cells that those
    /// before run on in; under its header rows, where they are drawn again.
    Rows {
        table: &'a TableCache,
        from: usize,
        merges: OpenMerges,
        header: bool,
    },
}

impl<'a> Text<'a> {
    fn whole(block: &'a BlockCache) -> Self {
        match block {
            BlockCache::Paragraph(cache) => Text::Lines {
                cache,
                from: 0,
                left: None,
                floats: true,
            },
            BlockCache::Table(table) => Text::Rows {
                table,
                from: 0,
                merges: OpenMerges::default(),
                header: false,
            },
        }
    }

    /// The paragraph the piece starts, if it does start one.
    fn opens(&self) -> Option<&'a ParagraphLayout> {
        match self {
            Text::Lines {
                cache,
                from: 0,
                left: None,
                ..
            } => Some(&cache.layout),
            _ => None,
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Text::Lines {
                cache, from, left, ..
            } => lines_of(cache, *from, left).is_empty(),
            Text::Rows { table, from, .. } => *from >= table.rows.len(),
        }
    }
}

fn lines_of<'s>(
    cache: &'s ParagraphCache,
    from: usize,
    left: &'s Option<Vec<LayoutLine>>,
) -> &'s [LayoutLine] {
    left.as_deref().unwrap_or(&cache.lines[from..])
}

/// A line's height in a balanced column, which counts its last line whole
/// (`LineHeight`).
fn line_height(cache: &ParagraphCache, l: &LayoutLine) -> f64 {
    let content = l.max_ascent + l.max_descent;
    cache.layout.line_height(l.max_font_pt, content, l.drawing_extra).advance
}

/// What a page that starts at `opens` holds of `blocks`, its section's, whose
/// lines are packed for a column `width` wide.
///
/// None where the page opens inside a table row. Declared, not measured: its
/// columns stay as they filled, one after another, because a part of a row is
/// cut to the room its page had.
pub(crate) fn held<'a>(
    blocks: &'a [BlockCache],
    opens: &ResumeAt,
    top: &PageTop,
    width: f64,
    font_cache: &FontCache,
) -> Option<Vec<Piece<'a>>> {
    let mut at = opens.entry_block();
    let mut text = match (opens, blocks.get(at)?) {
        (ResumeAt::RowSplit { .. }, _) => return None,
        (
            ResumeAt::RowWhole {
                next_row, merges, ..
            },
            BlockCache::Table(table),
        ) => Text::Rows {
            table,
            from: *next_row,
            merges: merges.clone(),
            header: table.repeats_header(*next_row, top.room),
        },
        // Its floats are on the page it started on, where its first line was to
        // stand, with or without that line.
        (ResumeAt::ParaLines { next_line, .. }, BlockCache::Paragraph(cache)) => Text::Lines {
            cache,
            from: *next_line,
            left: None,
            floats: false,
        },
        (
            ResumeAt::ParaItems {
                items_remaining, ..
            },
            BlockCache::Paragraph(cache),
        ) => {
            let placed = cache.logical().count() - items_remaining;
            let left = (placed > 0).then(|| {
                let items: Vec<Item> = cache.logical().skip(placed).cloned().collect();
                let width = width - cache.layout.indent_left_px - cache.layout.indent_right_px;
                if items.is_empty() {
                    return Vec::new();
                }
                pack_lines(
                    items,
                    width,
                    0.0,
                    font_cache,
                    &cache.tab_stops,
                    cache.layout.base_rtl,
                )
            });
            Text::Lines {
                cache,
                from: 0,
                left,
                floats: false,
            }
        }
        (_, block) => Text::whole(block),
    };
    let mut starts = match opens {
        ResumeAt::BlockBoundary { .. } | ResumeAt::PageBreakBeforeTop { .. } => {
            Some(opens.page_start())
        }
        _ => None,
    };
    if text.is_empty() {
        // A page break ended the block.
        at += 1;
        text = Text::whole(blocks.get(at)?);
        starts = Some(PageStart::BreakCharacter);
    }
    let before = match (&text, text.opens(), starts) {
        (
            Text::Rows {
                table,
                from,
                header: true,
                ..
            },
            ..,
        ) => {
            table.rows[..table.header_rows]
                .iter()
                .map(|r| r.height_px)
                .sum::<f64>()
                + table.header_gap(*from)
        }
        (_, Some(layout), Some(_)) if top.below_band => {
            paragraph_gap_parts(Some(gap_prev(None, 0.0)), layout).total
        }
        (_, Some(layout), Some(start)) if !top.suppress_spacing => {
            let above = at.checked_sub(1).and_then(|i| match &blocks[i] {
                BlockCache::Paragraph(cache) => cache.layout.style_id.as_deref(),
                BlockCache::Table(_) => None,
            });
            layout.space_at_page_top(above, start)
        }
        _ => 0.0,
    };
    let mut pieces = vec![Piece {
        text,
        before,
        inside: before,
    }];
    for pair in blocks[at..].windows(2) {
        let (mut before, mut inside) = (0.0, 0.0);
        if let BlockCache::Paragraph(cache) = &pair[1] {
            let prev = match &pair[0] {
                BlockCache::Paragraph(cache) => Some(&cache.layout),
                BlockCache::Table(_) => None,
            };
            let after = prev.map_or(0.0, |p| p.space_after.px());
            let gap = paragraph_gap_parts(Some(gap_prev(prev, after)), &cache.layout);
            (before, inside) = (gap.total - after, gap.total - gap.above_edge);
        }
        pieces.push(Piece {
            text: Text::whole(&pair[1]),
            before,
            inside,
        });
    }
    Some(pieces)
}

/// The height at which a line or row of `pieces` moves on to the next of
/// `cols` balanced columns. The last column takes all that is left.
///
/// That is the columns' mean height, unless it leaves the last column taller
/// than the text needs: a line does not divide, so the other columns can end
/// well short of the mean. Then it is the smallest height that holds all the
/// text. Where both are as short, how Word shares the lines out is not
/// measured, and the mean stands.
///
/// None where the tallest column would be no shorter than `room`, a full one:
/// a row that the page has cut between two columns can be taller.
///
/// The steps of the cursor are those of [`place`], so a height that fits here
/// fits there to the last bit.
pub(crate) fn column_height(pieces: &[Piece<'_>], cols: usize, room: f64) -> Option<f64> {
    /// A line or a row, and the space its block sets around it. `closing` is
    /// what a row needs under it where its column ends there.
    #[derive(Default)]
    struct Unit {
        before: f64,
        border_top: f64,
        height: f64,
        closing: f64,
        after: f64,
    }
    let mut units: Vec<Unit> = Vec::new();
    for piece in pieces {
        let first = units.len();
        let after = match &piece.text {
            Text::Lines {
                cache, from, left, ..
            } => {
                units.extend(lines_of(cache, *from, left).iter().map(|l| Unit {
                    height: line_height(cache, l),
                    ..Default::default()
                }));
                cache.layout.border_reserve_bottom() + cache.layout.space_after.px()
            }
            Text::Rows { table, from, .. } => {
                units.extend(
                    table
                        .rows
                        .iter()
                        .enumerate()
                        .skip(*from)
                        .map(|(r, row)| Unit {
                            height: row.height_px,
                            closing: table.border_below(r),
                            ..Default::default()
                        }),
                );
                table.closing_border()
            }
        };
        if let Some(u) = units.get_mut(first) {
            u.before = piece.before;
            u.border_top = piece
                .text
                .opens()
                .map_or(0.0, ParagraphLayout::border_reserve_top);
        }
        if let Some(u) = units[first..].last_mut() {
            u.after = after;
        }
    }
    // The tallest column when each but the last ends at `target`, and the
    // least height that keeps one more line or row in its column.
    let fill = |target: f64| {
        let (mut col, mut y, mut taken) = (1, 0.0, false);
        let (mut tallest, mut next) = (0.0_f64, f64::INFINITY);
        for (i, u) in units.iter().enumerate() {
            if y > 0.0 || i == 0 {
                y += u.before;
            }
            y += u.border_top;
            if y + u.height + u.closing > target {
                next = next.min(y + u.height + u.closing);
                if col < cols && taken {
                    col += 1;
                    y = 0.0;
                }
            }
            taken = true;
            y += u.height;
            tallest = tallest.max(y + u.closing);
            y += u.after;
        }
        (tallest, next)
    };
    let mean = units
        .iter()
        .map(|u| u.before + u.border_top + u.height + u.after)
        .sum::<f64>()
        / cols as f64;
    let mut least = units.iter().map(|u| u.height).sum::<f64>() / cols as f64;
    loop {
        let (tallest, next) = fill(least);
        if tallest <= least || !next.is_finite() {
            break;
        }
        least = next;
    }
    // Two columns as tall can differ by the rounding of their sums.
    let height = if fill(mean).0 <= least + 0.01 {
        mean
    } else {
        least
    };
    (fill(height).0 < room).then_some(height)
}

/// Place `pieces` on `page` in `columns` whose top is at `top`, each but the
/// last `target` high. Returns how far down the tallest goes.
///
/// `place_floats` places the floats a paragraph anchors, given the column the
/// paragraph starts in, its top edge and the top of its first line
/// (`FrameCtx::para_top`, from the columns' top).
///
/// Declared: a table that runs on into the next column does not draw its header
/// rows again there, and a column break in the text does not end a column.
pub(crate) fn place(
    pieces: Vec<Piece<'_>>,
    columns: &[ColumnDef],
    target: f64,
    page_width: f64,
    top: f64,
    page: &mut PageLayout,
    mut place_floats: impl FnMut(
        &ParagraphCache,
        &ColumnDef,
        f64,
        f64,
        &mut PageLayout,
    ) -> Result<(), JsValue>,
) -> Result<f64, JsValue> {
    let (mut col, mut y, mut taken, mut tallest) = (0, 0.0_f64, false, 0.0_f64);
    for (i, piece) in pieces.into_iter().enumerate() {
        let mut edge = y;
        if y > 0.0 || i == 0 {
            y += piece.before;
            edge = y - piece.inside;
        }
        match &piece.text {
            Text::Lines {
                cache,
                from,
                left,
                floats,
            } => {
                let layout = &cache.layout;
                let opens = piece.text.opens().is_some();
                if opens {
                    y += layout.border_reserve_top();
                }
                let lines = lines_of(cache, *from, left);
                for (li, line) in lines.iter().enumerate() {
                    let height = line_height(cache, line);
                    if y + height > target && taken && col + 1 < columns.len() {
                        col += 1;
                        tallest = tallest.max(y);
                        (y, edge) = (0.0, 0.0);
                    }
                    taken = true;
                    let column = &columns[col];
                    if li == 0 && *floats {
                        place_floats(cache, column, edge, y, page)?;
                    }
                    let (ml, mr) = (
                        column.x_offset_px,
                        page_width - column.x_offset_px - column.width_px,
                    );
                    let is_first = opens && li == 0;
                    let indent = if is_first {
                        layout.indent_first_line_px
                    } else {
                        0.0
                    };
                    let mut items = line.items.clone();
                    if layout.alignment == STJc::Both && li + 1 < lines.len() {
                        justify_line(
                            &mut items,
                            layout.available_width(page_width, ml, mr, indent),
                        );
                    }
                    let x_start = layout.x_start(page_width, ml, mr, line.width(), indent);
                    let placed = PagedLine {
                        segments: PagedLine::single(items, x_start),
                        para: cache.para_id.unwrap_or(PARA_SENTINEL),
                        baseline_y: top + y + line.max_ascent,
                        ascent: line.max_ascent,
                        line_height: height,
                        bar_tabs: cache.tab_stops.bar_xs(
                            ml + layout.indent_left_px,
                            page_width - mr - layout.indent_right_px,
                            layout.base_rtl,
                        ),
                        ..Default::default()
                    };
                    page.push(PageElement::Line(PagedLine {
                        is_first_line: is_first,
                        ..placed.decorated(layout, li, lines.len(), ml, page_width - mr)
                    }));
                    y += height;
                }
                y += layout.border_reserve_bottom() + layout.space_after.px();
            }
            Text::Rows {
                table,
                from,
                merges,
                header,
            } => {
                if *header {
                    let column = &columns[col];
                    for row in table.repeated_header_rows(column.x_offset_px, column.width_px, top)
                    {
                        page.push(PageElement::TableRow(row));
                    }
                }
                let (mut merges, mut rows, mut floats) =
                    (merges.clone(), Vec::new(), StoryFloats::default());
                for (row_idx, row) in table.rows.iter().enumerate().skip(*from) {
                    if y + merges.height(table, row_idx, top + y) + table.border_below(row_idx)
                        > target
                        && taken
                        && col + 1 < columns.len()
                    {
                        // The row above ends the column.
                        if row_idx > *from {
                            for merged in merges.break_at(table, row_idx - 1, top + y) {
                                merged.put_in(&mut rows, Some(&mut floats));
                            }
                            y += table.border_below(row_idx - 1);
                        }
                        col += 1;
                        tallest = tallest.max(y);
                        y = 0.0;
                    }
                    taken = true;
                    let column = &columns[col];
                    let height = merges.height(table, row_idx, top + y);
                    let x = column.x_offset_px + table.row_offset(row, column.width_px);
                    table.place_row(
                        row_idx,
                        x,
                        top + y,
                        &mut merges,
                        &mut rows,
                        Some(&mut floats),
                    );
                    y += height;
                }
                y += table.closing_border();
                rows.into_iter()
                    .for_each(|row| page.push(PageElement::TableRow(row)));
                page.anchored_images.append(&mut floats.images);
                page.positioned_text_boxes.append(&mut floats.text_boxes);
            }
        }
    }
    Ok(tallest.max(y))
}
