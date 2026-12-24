//! Floating tables (§17.4.57 `w:tblpPr`): a table that stands at a place of its
//! own, with the text around it.
//!
//! [`FloatingTable`] is what the property asks for, and the one reading of it.
//! The table stays a block of its text. When the page loop reaches it, it sets
//! the table's rows, as those of any table, at the place that
//! [`FloatingTable::place`] gives, and goes on with the text where the text was.
//! That keeps out of the table's box ([`FloatingTable::keeps_out`]). Text that
//! is on the page already gives way too: the page is laid out again.
//!
//! A header, a footer or a table cell has no page loop. Its text is set around its
//! tables once ([`set_text_around`]), for all the pages that show it. A header or
//! footer is as tall as that text, a cell as tall as the text and the tables.
//!
//! MEASURED IN WORD, by page counts, in compatibility modes 14 and 15 alike
//! where nothing else is said.
//!
//! The place:
//! - Without `vertAnchor` it counts from the margin, without `horzAnchor` from
//!   the column. The standard has both count from the page.
//! - From the text it counts from the top edge of the paragraph after the table,
//!   above that one's own space. Without `tblpY` it is there.
//! - `tblpX` counts from the left, also before a right-to-left paragraph and in
//!   a table shown right to left (§17.4.1). The standard has it count in the
//!   direction of the text.
//! - `w:jc` `center` (§17.4.28) centres the table whatever `tblpX` and
//!   `tblpXSpec` say. `w:tblInd` (§17.4.50) does nothing.
//! - Before mode 15 the table hangs out to the left by its left cell margin, in
//!   the body.
//!
//! The text:
//! - It stands beside the table, on both sides, where 21 pt are left after the
//!   distances to the text, and below it where 19 pt are. Its next word has to
//!   fit too.
//! - A table wider than its column keeps text out of the next column.
//! - What the table reaches up into gives way, by `topFromText` too. The table
//!   then stays where it was going to be.
//! - From mode 15 on, what line spacing adds to a line above the table may hang
//!   over it, as over the bottom of a page (`LineHeight`). Before that such a
//!   line goes below the table, and an empty paragraph too, but not one that
//!   ends a section.
//! - The text of the next section wraps around it as well.
//! - A paragraph that goes below the table has the space before it there too.
//! - So does a table in the text go below it, or stand beside it if all of its
//!   width fits there ([`TableCache::clear_of`]).
//! - A page break before that paragraph leaves the table on the page before, and
//!   so does a paragraph with no room under it.
//!
//! A table without room on its page:
//! - It is cut there, as any table is. Its later parts start at the top of their
//!   pages, under its header rows (§17.4.49). The text goes on beside the last
//!   part, or below it. Beside or above the others there is none.
//! - One placed from the page or its margins is cut so from mode 15 on. Before
//!   that it is lifted, to end at the edge of the paper.
//! - In columns, one that a column can hold goes to the next column whole.
//!
//! Two tables:
//! - They may stand over each other. `w:tblOverlap` `never` (§17.4.56) on either
//!   puts the later one below the earlier one.
//! - Two in a row with the same settings stand one below the other.
//!
//! In a header or a footer (measured in mode 15):
//! - Its text stands beside a narrow table, and the header does not grow by it.
//! - It stands below a table as wide as the text, and the header or footer grows
//!   by that. So does a footer by one that is placed from the page over its text.
//! - The margin that a table counts from is the page's own (§17.6.11), where a
//!   tall header leaves less: its text, which decides how tall it is, goes around
//!   the table. (A picture counts from what is left.)
//!
//! In a table cell:
//! - Its text stands beside a narrow table, as on a page, and the text above one
//!   that reaches up gives way.
//! - The table is cut with its row at the end of a page.
//! - The page that its place counts from is the cell, as for a picture there.
//! - It never hangs out by its cell margin, which would lay it over the border of
//!   the cell.
//!
//! Declared, not measured:
//! - In a cell the margin is the cell as well, and the table does not go above
//!   it. The table and the text beside it are cut at one height.
//! - Before mode 15 a table in a header or a footer hangs out as one in the body
//!   does.
//! - A footer that grows by a table placed from the page starts as much higher,
//!   and its text goes around the table from there. It keeps that height also
//!   where its text is then clear of the table.
//! - A table there is not cut, and no place counted from the text sets it above
//!   the paper. Its text is clear of both places of one that changes sides with
//!   the page.
//! - What the table is cut at is the bottom margin. One placed from the page that
//!   starts below that, and ends on the paper, stands there.
//! - Where the text that has to give way would take the table along to the next
//!   page, a table placed from the page goes there, and the text stays. (Word
//!   does this where the table is placed at the top margin, measured.) One placed
//!   from the text stands below the text above it instead, and so does any that
//!   would reach into the text of a section before.
//! - `w:jc` `right` puts the table at the right.
//! - Its rows' own `w:jc` and `w:tblInd` do nothing.
//! - In columns, a table placed from the page is lifted as before mode 15.
//! - The table is never set above the text area by a place counted from the text.
//! - `w:tblOverlap` is about two tables, whatever else floats.
//! - A `w:tblpPr` in a table style does nothing.
//!
//! These stay in the text, declared:
//! - A table in a note or a text box.
//! - In a cell, one with a drawing beside it that text goes around.
//! - In a header, a footer or a cell, any after its hundredth.
//! - In columns, one taller than a column. How Word cuts it is not known.
//! - Before mode 15, one placed from the page that is taller than the paper.
//! - One with `tblpYSpec` `inline`, as the standard says.
//!
//! DEVIATION, declared: a row with `w:cantSplit` (§17.4.6) is not cut. Word cuts
//! it in a floating table (measured), which the standard has no word for.

use std::ops::Range;

use ooxml_wml::types::{CTTblPPr, STHAnchor, STJcTable, STTblOverlap, STVAnchor, STXAlign, STYAlign, TableProperties};

use crate::engine::fonts::FontCache;
use crate::engine::units::{parse_twips_signed, pt_to_px, twips_to_px};
use crate::wml::drawing::{Room, WrapInfo, WrapMode, WrapTextSide};
use crate::wml::float::{ActiveFloat, AnchorAlign, AnchorHRelFrom, AnchorPos, AnchorVRelFrom, WRAP_EPS};
use crate::wml::float_resolve::{Anchor, FrameCtx, PageFrame};
use crate::wml::page::BlockCache;
use crate::wml::paragraph::{paragraph_gap_parts, space_below};
use crate::wml::section::ColumnDef;
#[cfg(doc)]
use crate::wml::table::TableCache;
use crate::wml::text_frame::exclusion;

/// The least room text has beside a table; with less it goes below. Chosen
/// between the two measured.
const LEAST_ROOM_PT: f64 = 20.0;

/// What a table's `w:tblpPr` and `w:tblOverlap` ask for.
pub(crate) struct FloatingTable {
    pub(crate) anchor: Anchor,
    /// Whether another one may stand over it.
    overlaps: bool,
    /// Where it stands in a [`Host`] on an odd page and an even one: from where
    /// that one's text starts, but down from the top of the page if the page
    /// places it. In the body the page loop places it.
    stands: [(f64, f64); 2],
}

/// A floating table, or the last part of one, on its page.
pub(crate) struct StandingTable {
    pub(crate) block_idx: usize,
    /// Which of the page's elements are its rows.
    pub(crate) rows: Range<usize>,
    /// Whether the page places it, and not the text.
    pub(crate) page_fixed: bool,
    /// [`FloatingTable::keeps_out`].
    pub(crate) keeps_out: Option<ActiveFloat>,
    overlaps: bool,
    left: f64,
    right: f64,
    top: f64,
    pub(crate) bottom: f64,
}

impl FloatingTable {
    /// What `props` ask for, those of a table aligned by `jc` in its direction
    /// `rtl`, that hangs out by `cell_margin` px before mode 15; `None` for a
    /// table in the text.
    pub(crate) fn of(props: &TableProperties, jc: STJcTable, rtl: bool, cell_margin: f64) -> Option<Self> {
        let place: &CTTblPPr = props.tblp_pr.as_deref()?;
        let px = |value: &Option<String>| value.as_deref().and_then(parse_twips_signed).map(twips_to_px);
        let (h_from, v_from) = (place.horz_anchor.unwrap_or(STHAnchor::Text), place.vert_anchor.unwrap_or(STVAnchor::Margin));
        let hang = if crate::legacy_layout() { cell_margin } else { 0.0 };
        let pos_h = match (jc, place.tblp_x_spec) {
            (STJcTable::Center, _) | (_, Some(STXAlign::Center)) => AnchorPos::Align(AnchorAlign::Center),
            (STJcTable::End | STJcTable::Right, _) if !rtl => AnchorPos::Align(AnchorAlign::Right),
            (_, Some(STXAlign::Right)) => AnchorPos::Align(AnchorAlign::Right),
            (_, Some(STXAlign::Inside)) => AnchorPos::Align(AnchorAlign::Inside),
            (_, Some(STXAlign::Outside)) => AnchorPos::Align(AnchorAlign::Outside),
            (_, Some(STXAlign::Left)) => AnchorPos::Offset(-hang),
            (_, None) => AnchorPos::Offset(px(&place.tblp_x).unwrap_or(0.0) - hang),
        };
        let pos_v = match place.tblp_y_spec {
            Some(STYAlign::Inline) => return None,
            // No alignment is allowed from the text, and one there is ignored.
            Some(align) if v_from != STVAnchor::Text => AnchorPos::Align(match align {
                STYAlign::Center => AnchorAlign::Center,
                STYAlign::Bottom => AnchorAlign::Bottom,
                STYAlign::Inside => AnchorAlign::Inside,
                STYAlign::Outside => AnchorAlign::Outside,
                STYAlign::Top | STYAlign::Inline => AnchorAlign::Top,
            }),
            _ => AnchorPos::Offset(px(&place.tblp_y).unwrap_or(0.0)),
        };
        let dist = |value: &Option<String>| px(value).unwrap_or(0.0).max(0.0);
        Some(Self {
            anchor: Anchor {
                width_px: 0.0,
                height_px: 0.0,
                pos_h,
                pos_v,
                h_relative_from: match h_from {
                    STHAnchor::Text => AnchorHRelFrom::Column,
                    STHAnchor::Margin => AnchorHRelFrom::Margin,
                    STHAnchor::Page => AnchorHRelFrom::Page,
                },
                v_relative_from: match v_from {
                    STVAnchor::Text => AnchorVRelFrom::Paragraph,
                    STVAnchor::Margin => AnchorVRelFrom::Margin,
                    STVAnchor::Page => AnchorVRelFrom::Page,
                },
                behind_text: false,
                wrap: WrapInfo {
                    mode: WrapMode::Frame { least: pt_to_px(LEAST_ROOM_PT), lift: 0.0 },
                    wrap_text: WrapTextSide::BothSides,
                    room: Room::default(),
                    dist_t: dist(&place.top_from_text),
                    dist_b: dist(&place.bottom_from_text),
                    dist_l: dist(&place.left_from_text),
                    dist_r: dist(&place.right_from_text),
                },
                text_after: usize::MAX,
            },
            overlaps: props.tbl_overlap.as_ref().is_none_or(|o| o.value != STTblOverlap::Never),
            stands: [(0.0, 0.0); 2],
        })
    }

    /// The table, laid out, is `width` by `height` px.
    pub(crate) fn set_size(&mut self, width: f64, height: f64) {
        (self.anchor.width_px, self.anchor.height_px) = (width, height);
    }

    pub(crate) fn height(&self) -> f64 {
        self.anchor.height_px
    }

    /// Whether the page places the table, and not the text.
    pub(crate) fn page_fixed(&self) -> bool {
        self.anchor.v_relative_from.is_page_fixed()
    }

    /// Whether the table is lifted where it has no room, and not cut.
    fn is_lifted(&self, columns: usize) -> bool {
        self.page_fixed() && (crate::legacy_layout() || columns > 1)
    }

    /// Whether the table stays in the text of a section in `columns` columns
    /// whose pages have `body` px of text on `paper` px.
    pub(crate) fn stays_in_text(&self, columns: usize, body: f64, paper: f64) -> bool {
        columns > 1 && self.height() > body || self.is_lifted(columns) && self.height() > paper
    }

    /// Where the table's top left corner goes in a cell whose text starts at
    /// `(left, top)`.
    pub(crate) fn stands_in_cell(&self, (left, top): (f64, f64)) -> (f64, f64) {
        let (x, y) = self.stands[0];
        (left + x, top + y)
    }

    /// The same on a page with a header or footer whose text starts there.
    pub(crate) fn stands_on_page(&self, (left, top): (f64, f64), odd_page: bool) -> (f64, f64) {
        let (x, y) = self.stands[usize::from(!odd_page)];
        (left + x, if self.page_fixed() { y } else { top + y })
    }

    /// Whether `other` asks for the same place, so that the two in a row stand
    /// one below the other.
    fn is_like(&self, other: &Self) -> bool {
        let (a, b) = (&self.anchor, &other.anchor);
        let dists = |a: &Anchor| [a.wrap.dist_t, a.wrap.dist_b, a.wrap.dist_l, a.wrap.dist_r];
        a.pos_h == b.pos_h && a.pos_v == b.pos_v && a.h_relative_from == b.h_relative_from && a.v_relative_from == b.v_relative_from
            && dists(a) == dists(b) && self.overlaps == other.overlaps
    }

    /// The table's left edge on the page of `ctx`.
    pub(crate) fn left(&self, ctx: &FrameCtx) -> f64 {
        self.anchor.resolve(ctx).0
    }

    /// Where the table's top left corner goes on the page of `ctx`, that has
    /// `others` on it, in a section in `columns` columns; and whether it stands
    /// there whatever room the text has. `above` is the table right before it.
    pub(crate) fn place(&self, ctx: &FrameCtx, columns: usize, others: &[StandingTable], above: Option<(usize, &Self)>) -> ((f64, f64), bool) {
        let (x, mut y) = self.anchor.resolve(ctx);
        if !self.page_fixed() || ctx.page.is_none() {
            y = y.max(ctx.story_top);
        }
        let repeats = above.filter(|(_, table)| table.is_like(self)).map(|(block_idx, _)| block_idx);
        // Each step goes below one more of them.
        for _ in others {
            let in_the_way = others.iter()
                .filter(|o| !(o.overlaps && self.overlaps) || repeats == Some(o.block_idx))
                .filter(|o| o.left < x + self.anchor.width_px - WRAP_EPS && o.right > x + WRAP_EPS)
                .filter(|o| o.top < y + self.height() - WRAP_EPS && o.bottom > y + WRAP_EPS);
            let Some(below) = in_the_way.map(|o| o.bottom).reduce(f64::max) else { break };
            y = below;
        }
        let paper = ctx.page.map_or(f64::INFINITY, |p| p.height);
        if self.is_lifted(columns) {
            return ((x, y.min(paper - self.height())), true);
        }
        let in_margin = self.page_fixed() && y >= ctx.story_top + ctx.content_height - WRAP_EPS && y + self.height() <= paper + WRAP_EPS;
        ((x, y), in_margin)
    }

    /// What the table, or a part of it `height` px tall, keeps text out of that
    /// stands in `columns`, with its top left corner at `at`.
    pub(crate) fn keeps_out(&self, at: (f64, f64), height: f64, columns: &[ColumnDef]) -> Option<ActiveFloat> {
        let mut out = exclusion(&Anchor { height_px: height, ..self.anchor.clone() }, at, columns)?;
        out.is_table = true;
        Some(out)
    }

    /// The table, or a part of it, that reaches from `(x, y)` down to `bottom`
    /// beside the text in `columns`.
    pub(crate) fn standing(&self, block_idx: usize, (x, y): (f64, f64), bottom: f64, rows: Range<usize>, columns: &[ColumnDef]) -> StandingTable {
        StandingTable {
            block_idx,
            rows,
            page_fixed: self.page_fixed(),
            keeps_out: self.keeps_out((x, y), bottom - y, columns),
            overlaps: self.overlaps,
            left: x,
            right: x + self.anchor.width_px,
            top: y,
            bottom,
        }
    }
}

/// What has floating tables in its text, other than the body: a header, a
/// footer or a table cell.
pub(crate) struct Host {
    /// An odd page and an even one, on which `inside` and `outside` are at other
    /// sides; none for a cell, which stands for its page (`FrameCtx::page`).
    pub(crate) pages: [Option<PageFrame>; 2],
    /// Where its text starts on them, and how wide that is.
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) width: f64,
}

/// The most tables that float in one [`Host`]; more stay in its text. That bounds
/// the work for each line, which goes around them all.
const MOST: usize = 100;

/// Stand the floating tables of `host` in their places, and set the text of its
/// `blocks` around them.
pub(crate) fn set_text_around(blocks: &mut [BlockCache], host: &Host, font_cache: &FontCache) {
    let mut count = 0;
    for block in blocks.iter_mut() {
        if let BlockCache::Table(table) = block {
            table.floating.take_if(|floating| {
                count += 1;
                count > MOST || floating.stays_in_text(1, f64::INFINITY, host.pages[0].map_or(f64::INFINITY, |page| page.height))
            });
        }
    }
    if count == 0 {
        return;
    }
    let column = [ColumnDef { x_offset_px: host.left, width_px: host.width }];
    let (mut tables, mut floats): (Vec<StandingTable>, Vec<ActiveFloat>) = Default::default();
    // The first time finds the tables' places. Where one reaches up into the text
    // above it, that gives way the second time.
    for placed in [false, true] {
        let (mut y, mut reaches_up) = (host.top, false);
        for i in 0..blocks.len() {
            let (before, rest) = blocks.split_at_mut(i);
            let Some((block, after)) = rest.split_first_mut() else { break };
            let above = BlockCache::paragraph_before(before, i);
            match block {
                BlockCache::Table(table) => match &mut table.floating {
                    Some(_) if placed => {}
                    Some(floating) => {
                        let gap = BlockCache::first_in_text(after).map_or_else(|| space_below(above), |next| next.gap_above(above).above_edge);
                        let last = before.last().and_then(BlockCache::floating).map(|last| (i - 1, last));
                        let mut at = host.pages.map(|page| floating.place(&FrameCtx {
                            page,
                            col_x_offset: host.left,
                            col_width: host.width,
                            story_top: 0.0,
                            para_top: y + gap,
                            first_line_top: y + gap,
                            content_height: page.map_or(host.width.max(1.0), |page| page.body_height),
                        }, 1, &tables, last).0).to_vec();
                        let from = if floating.page_fixed() && host.pages[0].is_some() { 0.0 } else { host.top };
                        floating.stands = [at[0], at[1]].map(|(x, top)| (x - host.left, top - from));
                        at.dedup();
                        for (x, top) in at {
                            let standing = floating.standing(i, (x, top), top + floating.height(), 0..0, &column);
                            reaches_up |= standing.keeps_out.as_ref().is_some_and(|f| f.overlaps_band(host.top, y));
                            floats.extend(standing.keeps_out.clone());
                            tables.push(standing);
                        }
                    }
                    None => {
                        y += space_below(above);
                        let (across, top) = table.clear_of(&floats, (host.left, host.width), y, f64::INFINITY);
                        table.moved = (across, top - y);
                        y = top + table.height();
                    }
                },
                BlockCache::Paragraph(paragraph) => {
                    let gap = paragraph_gap_parts(above, &paragraph.layout);
                    let first_line = y + gap.total + paragraph.layout.border_reserve_top() + paragraph.frame_room;
                    y = paragraph.set_around(&floats, (host.left, host.width), y + gap.above_edge, first_line, font_cache)
                        + paragraph.layout.border_reserve_bottom();
                }
            }
        }
        if !reaches_up {
            break;
        }
    }
}
