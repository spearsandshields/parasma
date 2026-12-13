//! Anchor-position resolution for floating/anchored drawings (§20.4.2.10,
//! §20.4.2.11). Single source of truth for the reference-frame arithmetic that
//! maps an anchored object's H/V relative-from + offset/alignment to an
//! absolute top-left in page px: this layer picks each base's reference span
//! out of the frame context, and `float::resolve_anchor_xy` places the object
//! inside it.
//!
//! Every base named by `ST_RelFromH` (§20.4.3.4) and `ST_RelFromV` (§20.4.3.5)
//! gets its own span. The two page matches are exhaustive — a base added to
//! either enum has to state its box here before the crate compiles — while the
//! pageless table-cell arms above them deliberately collapse the page bases
//! onto the cell's content box.

use crate::wml::float::{
    resolve_anchor_xy, AnchorHRelFrom, AnchorPos, AnchorSpan, AnchorVRelFrom,
};
use crate::wml::section::PageGeometry;

/// The page box a page-anchored object measures from: the sheet, its four
/// margins, its body band, and whether the page's DISPLAYED number is odd
/// (what `inside`/`outside` mirror on, §20.4.3.4).
///
/// The margins are the section's resolved ones, so `w:pgMar/@w:gutter`
/// (§17.6.11, "extra space added to the specified margin") is already inside
/// the left margin — or the right one under `w:rtlGutter` — exactly as the
/// text column sees it.
#[derive(Clone, Copy)]
pub(crate) struct PageFrame {
    pub width: f64,
    pub height: f64,
    pub margin_left: f64,
    pub margin_right: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    /// The top of the page's body band: `margin_top`, or lower when the
    /// header outgrows its margin and pushes the body down.
    pub body_top: f64,
    /// The height of the body band, between the lines the header and the
    /// footer leave it.
    pub body_height: f64,
    pub odd_page: bool,
}

impl PageFrame {
    /// The frame for the page of `geo` that displays `page_number`, whose
    /// body band starts at `body_top` and is `body_height` tall.
    ///
    /// Declared: `page_number` is the number the page SHOWS (§17.6.12
    /// `w:pgNumType/@w:start` can restart it), not its ordinal in the section
    /// or the document. §20.4.3.4 says `insideMargin` is "the left margin on
    /// odd pages" without saying which numbering decides, and this is the
    /// reading Word already demonstrates for the document's other parity rule,
    /// `w:evenAndOddHeaders` (§17.10.1) — see `LaidOutHdrFtr::slot_for_page`,
    /// which reads the same number.
    ///
    /// Declared: `w:mirrorMargins` (§17.15.1.57) is not read. It swaps the
    /// section's left and right margins on every second page, which moves the
    /// text column and every column box with it, so it is a page-geometry
    /// feature rather than an anchor one and is not resolved here. Documents
    /// that set it get unmirrored margins for text and floats alike, which is
    /// at least self-consistent.
    pub(crate) fn of(geo: &PageGeometry, page_number: i64, body_top: f64, body_height: f64) -> Self {
        Self {
            width: geo.width_px,
            height: geo.height_px,
            margin_left: geo.margin_left_px,
            margin_right: geo.margin_right_px,
            margin_top: geo.margin_top_px,
            margin_bottom: geo.margin_bottom_px,
            body_top,
            body_height,
            odd_page: page_number.rem_euclid(2) == 1,
        }
    }

    /// The left margin strip, from the page's left edge to the text's.
    fn left_margin_span(&self) -> AnchorSpan {
        AnchorSpan { start: 0.0, extent: self.margin_left }
    }

    /// The right margin strip, from the text's right edge to the page's.
    fn right_margin_span(&self) -> AnchorSpan {
        AnchorSpan { start: self.width - self.margin_right, extent: self.margin_right }
    }

    fn top_margin_span(&self) -> AnchorSpan {
        AnchorSpan { start: 0.0, extent: self.margin_top }
    }

    fn bottom_margin_span(&self) -> AnchorSpan {
        AnchorSpan { start: self.height - self.margin_bottom, extent: self.margin_bottom }
    }
}

/// The caller-scope reference frame an anchored object resolves against: the
/// page box, the current column, and where the anchor's paragraph has reached.
/// All fields are page-space px, already computed by the caller (the resolver
/// does no margin or column lookups of its own).
pub(crate) struct FrameCtx {
    /// The page the anchor sits on, or `None` for a float inside a table
    /// cell, which is laid out in cell-local coordinates and, as Word measures,
    /// wants no page or page margins beneath it (see `h_span`).
    pub page: Option<PageFrame>,
    pub col_x_offset: f64,
    pub col_width: f64,
    /// The top of the story the anchor's paragraph sits in: on a page, the
    /// body band (`PageFrame::body_top`) or the header's or footer's top; in
    /// a table cell, 0, the content top. The `paragraph` and `line` bases
    /// measure from it, as does every vertical base in a cell; a wrapping
    /// float on `paragraph` or `line` in the body or a cell is held at it
    /// (`resolve_anchor_position`).
    pub story_top: f64,
    /// The anchor paragraph's own top edge, as a depth below `story_top`:
    /// below the previous paragraph's space-after, above this one's
    /// space-before and top border (`ParagraphGap::above_edge`). `paragraph`
    /// measures from it.
    pub para_top: f64,
    /// The top of the anchor paragraph's first line, at the same depth.
    /// `line` measures from it.
    pub first_line_top: f64,
    pub content_height: f64,
}

impl FrameCtx {
    /// The horizontal reference box for each `ST_RelFromH` base (§20.4.3.4).
    fn h_span(&self, h_rel: AnchorHRelFrom) -> AnchorSpan {
        let column = AnchorSpan { start: self.col_x_offset, extent: self.col_width };
        // A float in a table cell has no page beneath it, and MEASURED IN WORD
        // it needs none: every horizontal base resolves to the cell's content
        // box, `page` to that box from the cell's origin.
        //
        // Word 16.109, 2026-11-27. A letter page, pgMar 72 all round, a table
        // at the body top whose probe cell spans x 216..516 pt, and a
        // `wrapSquare` shape used as a ruler: how much of the cell's band the
        // shape eats decides whether the document runs to a second page. At
        // offset 0, `page`, `margin`, `column` and `character` all ate the
        // band, which only the CELL's origin (216) can do — the page's (0) and
        // the body column's (72) leave the band untouched. Confirmed with the
        // wrap reversed (`wrapText="left"`, offset 330, where a page origin
        // eats the band and the cell origin puts the shape past its right
        // edge): the band stayed whole. The same documents with the float in
        // the body instead of a cell read `page` as 0 and `margin` as the text
        // margin, so the instrument does see a page when there is one.
        let Some(p) = self.page.as_ref() else {
            return match h_rel {
                AnchorHRelFrom::Page => AnchorSpan { start: 0.0, extent: self.col_width },
                _ => column,
            };
        };
        match h_rel {
            AnchorHRelFrom::Page => AnchorSpan { start: 0.0, extent: p.width },
            // "relative to the page margins": the text column box, between
            // the left and right margins — the whole of it, not the one column
            // the anchor happens to sit in.
            AnchorHRelFrom::Margin => AnchorSpan {
                start: p.margin_left,
                extent: p.width - p.margin_left - p.margin_right,
            },
            AnchorHRelFrom::LeftMargin => p.left_margin_span(),
            AnchorHRelFrom::RightMargin => p.right_margin_span(),
            // "the left margin on odd pages, right on even pages" (§20.4.3.4),
            // stated there with no reference to `w:mirrorMargins`.
            AnchorHRelFrom::InsideMargin => {
                if p.odd_page { p.left_margin_span() } else { p.right_margin_span() }
            }
            AnchorHRelFrom::OutsideMargin => {
                if p.odd_page { p.right_margin_span() } else { p.left_margin_span() }
            }
            AnchorHRelFrom::Column => column,
            // DEVIATION, declared: `character` positions relative to the
            // anchor's place within its run content, which this layer is not
            // given. It reads as the column, so an offset lands the object at
            // the column's left edge plus the offset instead of at the
            // anchor character's x.
            AnchorHRelFrom::Character => column,
        }
    }

    /// The vertical reference box for each `ST_RelFromV` base (§20.4.3.5).
    fn v_span(&self, v_rel: AnchorVRelFrom) -> AnchorSpan {
        let paragraph = AnchorSpan {
            start: self.story_top + self.para_top,
            extent: self.content_height,
        };
        let line = AnchorSpan {
            start: self.story_top + self.first_line_top,
            extent: self.content_height,
        };
        // No page in a table cell, so every base that names one of its margins
        // reads as the cell's content box — see `h_span` for the measurement.
        // `page`, `margin` and `topMargin` were measured on this axis too: a
        // shape on each of them at offset 0 narrowed the cell's text although
        // the page's origin (0) and the body's (72) both sit well above a cell
        // top at 272 pt, and one at `page` offset 600 — far below the table —
        // grew the cell instead of standing clear of it.
        let Some(p) = self.page.as_ref() else {
            return match v_rel {
                AnchorVRelFrom::Page => AnchorSpan { start: 0.0, extent: self.content_height },
                AnchorVRelFrom::Paragraph => paragraph,
                AnchorVRelFrom::Line => line,
                _ => AnchorSpan { start: self.story_top, extent: self.content_height },
            };
        };
        match v_rel {
            AnchorVRelFrom::Page => AnchorSpan { start: 0.0, extent: p.height },
            // "relative to the page margins": the body band, which is where
            // the text starts rather than where `w:pgMar/@w:top` is. A header
            // taller than its margin pushes the body down, and MEASURED IN
            // WORD this base follows it — the one page base that does.
            //
            // Word, letter page, `w:pgMar` top 1440 bottom 1152 and a header
            // ~244 pt tall, which puts the body top at ~280 pt and the pgMar
            // top at 72: a float on this base at offset 0 overlapped the text
            // where one at `page` offset 80 did not, excluding 72, and a
            // bisection put the base's start in 270..320 pt. Its extent came
            // out ~454 pt, which is the body height 792 − 280 − 57.6, not the
            // 662.4 between the two pgMar lines.
            //
            // So it is the two `effective_margin_*` lines, not the two raw
            // ones: the page's body band. The `w:pgMar` reading is reachable
            // from the same page frame if a later measurement overturns this
            // one.
            AnchorVRelFrom::Margin => AnchorSpan {
                start: p.body_top,
                extent: p.body_height,
            },
            AnchorVRelFrom::TopMargin => p.top_margin_span(),
            AnchorVRelFrom::BottomMargin => p.bottom_margin_span(),
            // §20.4.3.5 gives the vertical inside/outside pair no parity rule
            // where §20.4.3.4 gives the horizontal one; see `v_align_edge` for
            // the reading taken, of which this is the other half.
            AnchorVRelFrom::InsideMargin => {
                if p.odd_page { p.top_margin_span() } else { p.bottom_margin_span() }
            }
            AnchorVRelFrom::OutsideMargin => {
                if p.odd_page { p.bottom_margin_span() } else { p.top_margin_span() }
            }
            // "relative to the paragraph which contains the drawing anchor",
            // and MEASURED IN WORD that is the paragraph's own top EDGE. Word
            // 16.109, 2026-11-28, read through text flow: a wrapping slab
            // narrows only the lines it overlaps, and over a page filled to one
            // spare line the page count becomes a threshold test on the slab's
            // top, calibrated by `page` controls. A 36 pt space-before and a
            // 24 pt and a 30 pt top-border reserve each sat BELOW the base,
            // inside the paragraph's box, while the previous paragraph's 36 pt
            // space-after sat ABOVE it. With both non-zero the base is where
            // that space-after ends: 12 pt above the text after an after of
            // 24 pt and a before of 36 pt, and at the text after 36 and 24.
            // A space-before that contextual spacing removes is not in the box
            // either. At the top of the document the space-before is kept and
            // the base is the body top above it; a paragraph that opens a later
            // page by natural flow loses its space-before and measures from that
            // page's body top too (the body float site declares where the engine
            // still differs). A paragraph that breaks across pages measures from
            // its top on the page where it STARTS. The extent is the page's body
            // height, which bounds an aligned object rather than the paragraph's
            // own height. A float that wraps is held at the top of the body or
            // of its cell, not of a header or footer (`story_top`,
            // `resolve_anchor_position`).
            AnchorVRelFrom::Paragraph => paragraph,
            // DEVIATION, declared: `line` measures from the paragraph's FIRST
            // line, below its space-before and top border. The line holding the
            // anchor character is not known to this layer, so an anchor on a
            // later line measures from the first one's top instead of its own.
            AnchorVRelFrom::Line => line,
        }
    }
}

/// Resolve an anchored object's top-left to absolute page px from its H/V
/// relative-from + position children and the surrounding frame.
///
/// `hold` is whether a float that measures from its paragraph or its line is
/// held at `story_top`, so that no offset lifts it above the top of its
/// story. §20.4.2.11 sets no bound. Word holds a float that keeps text out,
/// as every wrap mode but `wrapNone` (§20.4.2.15) does, in the body and in a
/// table cell, so those callers pass whether it wraps; it holds none in a
/// header or footer (`Band::place`), which passes `false`.
/// MEASURED IN WORD 16.109, 2026-11-28: every wrapping kind at -50 pt from a
/// page's first paragraph, or -190 pt from one 140 pt down, sat on the body's
/// top line, which under a 150 pt header was the pushed body top, not
/// `w:pgMar`. Every `wrapNone` float, and by page counts a wrapping `margin`
/// one, sat where its offset put it. In a cell, by the same page counts, slabs
/// at -30 and -80 pt from its first paragraph narrowed its text as one at 0
/// did, and one at -80 pt from a paragraph 60 pt down missed that paragraph.
///
/// DEVIATION, declared: the frame's top is what is held, so a turned float's
/// covered box or its `distT` can still reach above the line (not measured).
/// Text laid out above the anchor before its floats resolve does not wrap
/// around a held float; in Word it does.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_anchor_position(
    pos_h: &AnchorPos,
    pos_v: &AnchorPos,
    h_rel: AnchorHRelFrom,
    v_rel: AnchorVRelFrom,
    w: f64,
    h: f64,
    hold: bool,
    ctx: &FrameCtx,
) -> (f64, f64) {
    // A cell float has no page, so no parity either: `inside`/`outside` read
    // there as they do on an odd page.
    let odd_page = ctx.page.as_ref().is_none_or(|p| p.odd_page);
    let (x, y) = resolve_anchor_xy(pos_h, pos_v, w, h, ctx.h_span(h_rel), ctx.v_span(v_rel), odd_page);
    let held = hold && matches!(v_rel, AnchorVRelFrom::Paragraph | AnchorVRelFrom::Line);
    (x, if held { y.max(ctx.story_top) } else { y })
}
