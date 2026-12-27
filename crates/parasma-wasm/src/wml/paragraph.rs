//! Paragraph layout (§17.3.1 — the orchestration + paragraph-property half).
//! Verbatim relocation from `lib.rs`: the paragraph orchestrator
//! (`layout_paragraph`), paragraph-property resolution (`ParagraphLayout` +
//! `ParagraphLayout::from_resolved`/`place_line`/`available_width`/`line_height`),
//! the per-paragraph cache (`ParagraphCache`), tab-stop *types* and resolution
//! (`TabAlignment`/`TabLeader`/`ResolvedTabStops`/`resolve_paragraph_tab_stops`),
//! and the paragraph/character style-chain collectors
//! (`collect_paragraph_style_chain`/`collect_paragraph_style_rprs`).
//!
//! The UAX#14 line breaker + measurement half (`collect_items`/`pack_lines`/
//! `justify`) lives in the sibling `wml/linebreak.rs`, which imports
//! `ResolvedTabStops`/`TabAlignment`/`TabLeader`/`collect_paragraph_style_rprs`
//! from here via `crate::`; the float-aware packer lives in `wml/float.rs`.
//! `layout_paragraph` calls `collect_items`/`pack_lines` from `wml::linebreak`.
//!
//! `collect_char_style_rprs` deliberately STAYS in `lib.rs` (its only consumers
//! are `RunStyle::from_resolved` and the codepoint/font precompute, both in
//! lib) — moving it would only add a re-export with no cross-module benefit.
//! `resolve_run_option`/`check_toggle` STAY in `lib.rs` (they have lib-side
//! consumers too) and are imported here via `crate::`; the small private
//! helpers used solely by `from_resolved` (`resolve_ppr_option`/
//! `resolve_ppr_indent`) travel here with it.
//!
//! Purity is enforced by the oracle snapshot tests — their geometry hashes
//! must not drift on a pure move.

use std::collections::HashMap;
use std::rc::Rc;

use wasm_bindgen::JsValue;

use ooxml_wml::ext::{ParagraphExt, StyleContext};
use ooxml_wml::types::{STJc, STLineSpacingRule};

use crate::engine::fonts::{
    font_metrics, resolve_font_with_fallbacks, try_resolve_font, FaceCache, FontCache,
    ThemeFonts, DEFAULT_FONT_FAMILY, DEFAULT_FONT_PT,
};
use crate::engine::paint::{RunStyle, Underline};
use crate::engine::units::{pt_to_px, twips_to_px};
use crate::wml::loader::DEFAULT_PARAGRAPH_STYLE_KEY;
use crate::wml::border::{resolve_border_edge, BorderEdge};
use crate::wml::float::{clear_below_floats, first_word_room, pack_lines_around_floats, ActiveFloat, WrappedLine};
use crate::wml::float_resolve::Anchor;
use crate::wml::kashida;
use crate::wml::linebreak::{
    apply_east_asian_refinements, collect_items, hang_ending_blank, hold_words, justify,
    pack_lines, part_east_asian, AnchoredImageInfo, AnchoredTextBoxInfo, BreakAfter, EaToggles,
    Fill, ImageItem, LayoutLine, LineEnd, Measure, Unaligned,
};
use crate::wml::math;
use crate::wml::note_area::Foot;
use crate::engine::geom::Insets;
use crate::wml::drawing::{BoxContent, Room};
use crate::wml::numbering::{NumberingLevelDef, NumberingMarker};
use crate::wml::render::fitted_height;
use crate::wml::text_frame::{FrameProps, TextFrame};
use crate::{check_toggle, resolve_run_option, Item, LineSegment};

// ─── Tab stop types ────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabAlignment {
    Left,
    Center,
    Right,
    /// Decimal tab (§17.18.84, ST_TabJc="decimal"): the following text is placed
    /// so its decimal sign (`engine::text_lines::decimal_sign`) sits AT the stop
    /// x. Text with no sign right-aligns its end at the stop.
    Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabLeader {
    None,
    Dot,
    Hyphen,
    Underscore,
    Heavy,
    MiddleDot,
}

pub(crate) struct ResolvedTabStops {
    pub(crate) custom: Vec<(f64, TabAlignment, TabLeader)>,
    /// Bar-tab rule positions (§17.18.84 ST_TabJc "bar"), leading-edge-relative
    /// px like `custom`. A bar tab "does not result in a custom tab stop in the
    /// parent paragraph (this tab stop location shall be skipped when
    /// positioning custom tab characters), but instead shall be used to draw a
    /// vertical line (or bar) at this location" — so bars are EXCLUDED from
    /// `custom` (never advance text) and painted per line at these positions.
    pub(crate) bars: Vec<f64>,
    pub(crate) default_interval: f64,
    /// Where the margin lies in this frame's advance space: the leading
    /// indent. Automatic stops fall at multiples of `default_interval` from
    /// it (§17.15.1.25).
    pub(crate) default_origin: f64,
    /// The paragraph's text edges in this frame, for absolute tabs.
    pub(crate) edges: TabEdges,
}

/// A paragraph's margins and indents in the tab frame (x = 0 at the
/// leading indent), which an absolute position tab aims at (§17.3.3.23).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TabEdges {
    pub(crate) margin_start: f64,
    pub(crate) indent_end: f64,
    pub(crate) margin_end: f64,
}

impl TabEdges {
    /// The edges of a paragraph laid out in `content_width`.
    fn of(layout: &ParagraphLayout, content_width: f64) -> Self {
        let (leading, trailing) = layout.side_indents();
        let indent_end = layout.text_width(content_width);
        Self { margin_start: -leading, indent_end, margin_end: indent_end + trailing }
    }
}

/// An absolute position tab (§17.3.3.23 `w:ptab`): it advances to the start,
/// centre or end of the text margins or the paragraph's indents, whatever
/// tab stops the paragraph has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AbsoluteTab {
    pub(crate) alignment: TabAlignment,
    pub(crate) relative_to_margin: bool,
}

impl AbsoluteTab {
    pub(crate) fn of(ptab: &ooxml_wml::types::CTPTab) -> (Self, TabLeader) {
        use ooxml_wml::types::{STPTabAlignment as A, STPTabLeader as L, STPTabRelativeTo as R};
        let alignment = match ptab.alignment {
            A::Left => TabAlignment::Left,
            A::Center => TabAlignment::Center,
            A::Right => TabAlignment::Right,
        };
        let leader = match ptab.leader {
            L::None => TabLeader::None,
            L::Dot => TabLeader::Dot,
            L::Hyphen => TabLeader::Hyphen,
            L::Underscore => TabLeader::Underscore,
            L::MiddleDot => TabLeader::MiddleDot,
        };
        (Self { alignment, relative_to_margin: matches!(ptab.relative_to, R::Margin) }, leader)
    }

    /// The x this tab aims at within `edges`.
    pub(crate) fn target(self, edges: TabEdges) -> f64 {
        let (start, end) = if self.relative_to_margin {
            (edges.margin_start, edges.margin_end)
        } else {
            (0.0, edges.indent_end)
        };
        match self.alignment {
            TabAlignment::Center => (start + end) / 2.0,
            TabAlignment::Right | TabAlignment::Decimal => end,
            TabAlignment::Left => start,
        }
    }
}

impl ResolvedTabStops {
    /// Positions and `current_x` are in the paragraph's LOGICAL advance space,
    /// which per §17.3.1.37 is leading-edge-relative ("the left edge for a
    /// left-to-right paragraph, and the right edge for a right-to-left
    /// paragraph") — so the same walk serves both directions; for a base-RTL
    /// paragraph its start alignment, at the right, plus the UAX#9 L2 reorder
    /// map the logical distances onto the right edge (see
    /// `pack_lines`/`bidi.rs`).
    pub(crate) fn next_stop(&self, current_x: f64) -> (f64, TabAlignment, TabLeader) {
        for &(pos, align, leader) in &self.custom {
            if pos > current_x + 1.0 {
                return (pos, align, leader);
            }
        }
        let n = (((current_x + self.default_origin) / self.default_interval).floor() as i64).saturating_add(1);
        (n as f64 * self.default_interval - self.default_origin, TabAlignment::Left, TabLeader::None)
    }

    /// Absolute page-x of each bar-tab rule for one placed line. §17.3.1.37:
    /// positions are leading-edge-relative, so LTR measures rightward from the
    /// leading (left indent) edge and RTL leftward from the right one.
    pub(crate) fn bar_xs(&self, leading_left: f64, leading_right: f64, base_rtl: bool) -> Vec<f64> {
        if self.bars.is_empty() {
            return Vec::new();
        }
        self.bars.iter()
            .map(|&pos| if base_rtl { leading_right - pos } else { leading_left + pos })
            .collect()
    }
}
// ─── Per-paragraph layout (cached for future incremental relayout) ───────────

pub(crate) struct ParagraphCache {
    pub(crate) layout: ParagraphLayout,
    pub(crate) lines: Vec<LayoutLine>,
    pub(crate) anchored_images: Vec<AnchoredImageInfo>,
    pub(crate) anchored_text_boxes: Vec<AnchoredTextBoxInfo>,
    /// The text frames that stand where this paragraph puts them, those right
    /// before it in the text (`wml::text_frame::lift`).
    pub(crate) frames: Vec<TextFrame>,
    /// How much lower its text starts for them, px, in a header or footer
    /// (`StoryCache::make_room`). In the body it goes around them as around any
    /// float.
    pub(crate) frame_room: f64,
    /// Where floating tables are in the way of the paragraph in a table cell, a
    /// header or a footer ([`set_around`](Self::set_around)): of each line, the
    /// room above it, and its text, placed from where the text around it starts.
    /// `lines` hold no items then, and `logical_items` has them. In the body the
    /// page loop sets each line where it stands.
    around: Vec<(f64, Vec<LineSegment>)>,
    /// Whether it is empty and only there to end a section (§17.6.18).
    only_ends_section: bool,
    pub(crate) footnote_ids: Vec<i64>,
    pub(crate) endnote_ids: Vec<i64>,
    /// The paragraph's fully resolved tab stops (§17.3.1.38 hierarchy merge).
    /// Carried so every re-pack site — the unequal-columns reflow
    /// (unequal-width column balancing) and the float-aware packer — reuses the
    /// SAME stops the pre-packed lines were built with, and so bar-tab rule
    /// positions (§17.18.84) reach the per-line paint.
    pub(crate) tab_stops: ResolvedTabStops,
    /// The id that the paragraph is captured with, or `None` in a text that
    /// cannot be selected (hdr/ftr, textbox — `layout_paragraph` passed
    /// `capture: None`). Propagated to every `PagedLine.para` at pagination time.
    pub(crate) para_id: Option<u32>,
    /// The paragraph's items in LOGICAL order, before `pack_lines` permuted each
    /// line into UAX#9 visual order — `Some` only when `bidi::may_reorder` holds,
    /// i.e. for base-RTL and direction-marked paragraphs and those with
    /// right-to-left text. Re-pack sites read it through
    /// [`ParagraphCache::logical`]. Its text boxes are filled along with the
    /// lines' (`render::layout_inline_text_boxes`).
    pub(crate) logical_items: Option<Vec<Item>>,
}

/// The height of a line, or of lines below one another: how far down they move
/// what follows, and how much room they need on a page that ends with them.
///
/// The two differ by what automatic spacing above one line adds to a line
/// (§17.3.1.33), which lies below its text. The last line of a page or column
/// may hang that over the bottom margin. MEASURED IN WORD at 1.15, 1.5 and 2
/// lines, with a drawing in the line and without, and at 2 lines in
/// compatibility modes 12, 14 and 15. Exact and least heights, and spacing
/// below one line, are needed whole.
///
/// Only [`overflows`](Self::overflows) asks for the second, for a page, a
/// column and, declared and not measured, a text box whose story runs on in the
/// next one; and [`over_table`](Self::over_table), for a line above a floating
/// table.
/// Everything else counts a last line whole, as `advance`: a table row
/// (measured) and, declared and not measured, the part of a row that a page cuts
/// off, the height of a text box's story, a header, a footer and the height that
/// balanced columns even out to (`balance::column_height`). Not measured either
/// is where the shading and the borders of a line that hangs over end: they are
/// drawn as around any line, so over the margin.
#[derive(Clone, Copy)]
pub(crate) struct LineHeight {
    pub(crate) advance: f64,
    needs: f64,
    /// Whether this is the line of a paragraph that only ends a section.
    ends_section: bool,
}

impl LineHeight {
    /// Lines, or a table row, that a page has to hold whole.
    pub(crate) fn whole(height: f64) -> Self {
        Self { advance: height, needs: height, ends_section: false }
    }

    /// `next` set `gap` below these lines.
    pub(crate) fn then(self, gap: f64, next: Self) -> Self {
        let above = self.advance + gap;
        Self { advance: above + next.advance, needs: above + next.needs, ends_section: false }
    }

    /// Whether the lines, set at `y`, run over the bottom of a page, a column
    /// or a linked text box that ends at `room`. The one test of a line against
    /// that bottom; where notes stand on the page, `wml::note_area` puts it.
    pub(crate) fn overflows(self, y: f64, room: f64) -> bool {
        self.needs_to(y) > room
    }

    /// How far down the lines, set at `y`, need room.
    pub(crate) fn needs_to(self, y: f64) -> f64 {
        y + self.needs
    }

    /// How much of the lines may hang over a floating table below them: what
    /// spacing adds, as over the bottom of a page, from compatibility mode 15
    /// on. Before that, only an empty paragraph that ends a section does so
    /// (measured in Word in modes 14 and 15).
    pub(crate) fn over_table(self) -> f64 {
        if crate::legacy_layout() && !self.ends_section { 0.0 } else { (self.advance - self.needs).max(0.0) }
    }
}

impl ParagraphCache {
    /// The height of some of the paragraph's `lines`, which are one at the least
    /// (its mark's).
    pub(crate) fn height(&self, lines: std::ops::Range<usize>) -> LineHeight {
        let line = |i: usize| {
            let l = &self.lines[i];
            let height = self.layout.line_height(l.max_font_pt, l.max_ascent + l.max_descent, l.drawing_extra);
            self.layout.over_border(height, i + 1 == self.lines.len())
        };
        let height = lines.map(line).reduce(|above, below| above.then(0.0, below)).unwrap_or(LineHeight::whole(0.0));
        LineHeight { ends_section: self.only_ends_section, ..height }
    }

    /// Whether line `line`, with `y` as its top, starts the next page or column
    /// rather than this one, which ends at `foot`: it has no room here, or a
    /// note it refers to has none; or, under widow control (§17.3.1.44), a line
    /// of the paragraph would be alone on a page, its first (an orphan) or its
    /// last (a widow).
    pub(crate) fn breaks_before(&self, line: usize, y: f64, foot: Foot) -> bool {
        let n = self.lines.len();
        let overflows = |last: usize| {
            let lines = line..last + 1;
            last < n && foot.is_overrun(self.height(lines.clone()), y, &self.refs_of(lines))
        };
        overflows(line) || self.layout.widow_control && if line == 0 {
            // Only the first line would fit here; or, in a three-line
            // paragraph, moving the last line would strand the first: the whole
            // paragraph starts the next page.
            overflows(1) || (n == 3 && overflows(2))
        } else {
            n > 2 && n - line == 2 && overflows(line + 1)
        }
    }

    /// Which of the paragraph's items, in logical order, an anchor of it stands
    /// before: the line of that item is the object's. The last one, if it
    /// stands at the end of the text. The text is read once for all of them.
    pub(crate) fn item_after(&self) -> impl Fn(&Anchor) -> usize {
        // How much text there is up to the end of each item.
        let ends: Vec<usize> = self.logical().scan(0, |text, item| {
            *text += item.span();
            Some(*text)
        }).collect();
        move |anchor| {
            let last = ends.len().saturating_sub(1);
            let Some(before) = ends.last().map(|text| text.saturating_sub(anchor.text_after)).filter(|before| *before > 0) else { return 0 };
            (ends.partition_point(|end| *end < before) + 1).min(last)
        }
    }

    /// The paragraph's items in logical order, as they were before any line
    /// was broken: the spaces dropped at the wraps are back in their places.
    /// Every re-pack of the whole paragraph starts from these.
    ///
    /// `lines` hold UAX #9 visual order, as `pack_lines` permutes each finished
    /// line, so re-packing them would break the words in the wrong order, and
    /// a second L2 pass does not repair it: L2 is not idempotent on a visual
    /// sequence. `logical_items` carries the stream of exactly the paragraphs
    /// L2 can touch; in every other one the lines are in logical order.
    pub(crate) fn logical(&self) -> impl Iterator<Item = &Item> {
        let kept = self.logical_items.iter().flatten();
        let lines = if self.logical_items.is_none() { self.lines.as_slice() } else { &[] };
        kept.chain(lines.iter().flat_map(LayoutLine::unbroken))
    }

    /// What places each of the paragraph's floating objects: its pictures, then
    /// its text boxes, shapes, groups and canvases, then its text frames.
    pub(crate) fn anchors(&self) -> impl Iterator<Item = &Anchor> {
        self.anchored_images.iter().map(|ai| &ai.anchor)
            .chain(self.anchored_text_boxes.iter().map(|tb| &tb.anchor))
            .chain(self.frames.iter().map(|frame| &frame.anchor))
    }

    /// A paragraph that is not in the document: one line with nothing in it.
    pub(crate) fn blank() -> Self {
        Self {
            layout: ParagraphLayout::blank(),
            lines: vec![LayoutLine::new()],
            anchored_images: Vec::new(),
            anchored_text_boxes: Vec::new(),
            frames: Vec::new(),
            frame_room: 0.0,
            around: Vec::new(),
            only_ends_section: false,
            footnote_ids: Vec::new(),
            endnote_ids: Vec::new(),
            tab_stops: ResolvedTabStops {
                custom: Vec::new(),
                bars: Vec::new(),
                default_interval: 48.0,
                default_origin: 0.0,
                edges: TabEdges::default(),
            },
            para_id: None,
            logical_items: None,
        }
    }

    /// Whether the paragraph has nothing but its mark: no text, and no object
    /// in its line or floating.
    pub(crate) fn is_empty(&self) -> bool {
        self.lines.iter().all(|l| l.items.is_empty()) && self.anchors().next().is_none()
    }

    /// How line `li` ends.
    pub(crate) fn line_end(&self, li: usize) -> LineEnd {
        LineEnd::of(self.lines[li].ends_with, li + 1 == self.lines.len())
    }

    /// How much room floating tables take above line `li`.
    pub(crate) fn room_above(&self, li: usize) -> f64 {
        self.around.get(li).map_or(0.0, |(above, _)| *above)
    }

    /// How tall the paragraph's lines are, with that room.
    pub(crate) fn text_height(&self) -> f64 {
        self.height(0..self.lines.len()).advance + self.around.iter().map(|(above, _)| above).sum::<f64>()
    }

    /// The paragraph's lines, each about `line` tall, broken again between `left`
    /// and `right` around `floats`, from `y` on, which goes below those that leave
    /// its first word no room.
    pub(crate) fn lines_around(
        &self, floats: &[ActiveFloat], line: LineHeight, y: &mut f64, (left, right): (f64, f64), font_cache: &FontCache,
    ) -> Vec<WrappedLine> {
        let items: Vec<Item> = self.logical().cloned().collect();
        clear_below_floats(floats, y, 0.0, line, left, right, first_word_room(&items), f64::INFINITY, false);
        pack_lines_around_floats(
            items, floats, left, right, self.layout.indent_first_line_px, line, *y, self.layout.alignment, self.layout.base_rtl,
            font_cache, &self.tab_stops,
        )
    }

    /// Set the paragraph around `floats`, all of them tables, in a story whose
    /// text starts at `left` and is `width` wide. The paragraph's top edge is at
    /// `edge` and its first line at `y`. Returns where its last line ends.
    pub(crate) fn set_around(
        &mut self, floats: &[ActiveFloat], (left, width): (f64, f64), edge: f64, y: f64, font_cache: &FontCache,
    ) -> f64 {
        let is_clear = |bottom: f64| !floats.iter().any(|f| f.overlaps_band(edge, bottom));
        if self.around.is_empty() && is_clear(y + self.text_height()) {
            return y + self.text_height();
        }
        let line = self.height(0..1);
        let left_edge = left + self.layout.indent_left_px;
        let edges = (left_edge, (left + width - self.layout.indent_right_px).max(left_edge));
        // One that goes below a table has its own space there too.
        let mut top = edge;
        if y > edge {
            clear_below_floats(floats, &mut top, 0.0, line, edges.0, edges.1, first_word_room(self.logical()), f64::INFINITY, false);
        }
        top += y - edge;
        let set = self.lines_around(floats, line, &mut top, edges, font_cache);
        let mut above = top - y;
        if set.iter().all(|line| line.segments.is_empty()) {
            // It holds nothing but its mark.
            self.around = vec![(above, self.placed_line(0, width, 0.0, 0.0))];
            return y + self.text_height();
        }
        if self.logical_items.is_none() {
            self.logical_items = Some(self.logical().cloned().collect());
        }
        (self.lines, self.around) = (Vec::new(), Vec::new());
        for mut line in set {
            if line.segments.is_empty() {
                above += line.height(&self.layout).advance;
                continue;
            }
            self.lines.push(LayoutLine::of(&line));
            line.segments.iter_mut().for_each(|segment| segment.x_start -= left);
            self.around.push((std::mem::take(&mut above), line.segments));
        }
        y + self.text_height()
    }

    /// Line `li` set between the margins of a page, a cell or a box as the
    /// paragraph's alignment says ([`ParagraphLayout::place_line`]), or around
    /// the floating tables there.
    pub(crate) fn placed_line(
        &self,
        li: usize,
        page_width_px: f64,
        margin_left_px: f64,
        margin_right_px: f64,
    ) -> Vec<LineSegment> {
        if let Some((_, segments)) = self.around.get(li) {
            let moved = |s: &LineSegment| LineSegment { x_start: margin_left_px + s.x_start, ..s.clone() };
            return segments.iter().map(moved).collect();
        }
        let indent = if li == 0 {
            self.layout.indent_first_line_px
        } else {
            0.0
        };
        vec![self.layout.place_line(
            self.lines[li].items.clone(),
            page_width_px,
            margin_left_px,
            margin_right_px,
            indent,
            self.line_end(li),
        )]
    }

    /// Break the paragraph's lines again for a content box `content_width`
    /// wide: the lines, and the tab edges (§17.3.3.23), that laying it out at
    /// that width would have given. Nothing else depends on the width, so
    /// nothing is shaped or resolved again, and no list counter, paragraph id
    /// or comment range moves on.
    pub(crate) fn repack(&mut self, content_width: f64, font_cache: &FontCache) {
        self.tab_stops.edges = TabEdges::of(&self.layout, content_width);
        let items: Vec<Item> = match &self.logical_items {
            Some(items) => {
                // A paragraph can be long, so not both at once.
                if !items.is_empty() {
                    self.lines = Vec::new();
                }
                items.clone()
            }
            None => self.lines.iter_mut()
                .flat_map(|l| l.items.drain(..).chain(l.dropped_space.take().map(|it| *it)))
                .collect(),
        };
        // A paragraph that holds nothing keeps its one line, its mark's.
        if !items.is_empty() {
            self.lines = self.layout.pack(items, content_width, &self.tab_stops, font_cache);
        }
    }

    /// Keep the first `kept` lines `before`, the same paragraph laid out at
    /// another width, was broken into, and break the rest of its text again
    /// for a content box `content_width` wide, the width this one has.
    pub(crate) fn repack_below(&mut self, before: ParagraphCache, kept: usize, content_width: f64, font_cache: &FontCache) {
        let taken = before.lines[..kept].iter().map(LayoutLine::consumed).sum();
        let rest: Vec<Item> = before.logical().skip(taken).cloned().collect();
        self.lines = before.lines;
        self.lines.truncate(kept);
        if !rest.is_empty() {
            let width = self.layout.text_width(content_width);
            self.lines.extend(pack_lines(rest, width, 0.0, font_cache, &self.tab_stops, self.layout.base_rtl));
        }
    }
}

/// Width of the slot a numbering marker takes on the first line; the text
/// begins at its end (§17.9.28 `w:suff`):
///
/// - `tab`: the text goes to the next tab stop after the number, the hanging
///   indent's implicit stop when the number ends before it, else the next
///   custom or automatic stop (so "Article 10." jumps on instead of
///   colliding with its text);
/// - `space`: the number and one space (`advance` carries it);
/// - `nothing`: the number alone.
///
/// An empty marker (`numFmt="none"`, empty `lvlText`) takes no room. `start`
/// is where the first line begins in the paragraph's advance frame (its
/// first-line offset); `glyphs` the number's own width.
fn marker_slot_width(
    marker_empty: bool,
    suffix: ooxml_wml::types::STLevelSuffix,
    start: f64,
    glyphs: f64,
    advance: f64,
    tab_stops: &ResolvedTabStops,
) -> f64 {
    use ooxml_wml::types::STLevelSuffix as S;
    if marker_empty {
        return 0.0;
    }
    match suffix {
        S::Nothing => glyphs,
        S::Space => advance,
        S::Tab => (tab_stops.next_stop(start + glyphs).0 - start).max(glyphs),
    }
}

/// Where a paragraph stands.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParaPlace {
    /// In the body, a header or footer, a note or a text box.
    Flow,
    /// In a table cell.
    Cell,
}

/// Lay out ONE paragraph into a [`ParagraphCache`]: the shaped, wrapped lines
/// plus the resolved line-box metrics (indents, before/after spacing, line
/// height, shading, numbering marker) the page assembler needs to place and
/// paint it. This is the paragraph-level orchestrator — it resolves the style
/// chain, collects break-bounded items ([`crate::wml::linebreak::collect_items`]),
/// packs them into lines against the content width, then applies numbering /
/// tab-stops / justification. Governing spec: §17.3.1.x paragraph properties
/// (indent §17.3.1.12, spacing §17.3.1.33, justification §17.3.1.13). A text
/// box in its runs that fits its text lays its story out with the
/// document's `numbering_levels` ([`fitted_height`]).
// Positional orchestrator args; struct-ification deferred to a dedicated pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_paragraph(
    font_cache: &FontCache,
    paragraph: &ooxml_wml::types::Paragraph,
    content_width: f64,
    marker: Option<&NumberingMarker>,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
    table_style_rprs: &[&ooxml_wml::types::RunProperties],
    table_style_pprs: &[&ooxml_wml::types::CTPPrGeneral],
    grid_pitch_px: Option<f64>,
    place: ParaPlace,
    // Selection capture — `Some` in a text that can be selected (`ParaCapture`).
    capture: Option<&mut crate::wml::select::ParaCapture>,
) -> Result<ParagraphCache, JsValue> {
    // This paragraph's shaping scope: the EA re-measure pass and the
    // numbering marker reuse whatever faces they build. `collect_items` holds
    // its own (its run walk is the bulk of the shaping).
    let faces = FaceCache::new();
    let list = marker.and_then(|m| m.p_pr.as_deref().map(|ppr| ListPpr { ppr, direct: m.direct }));
    let mut layout = ParagraphLayout::from_resolved(paragraph, style_ctx, default_ppr, list, table_style_pprs, grid_pitch_px, theme_fonts);
    layout.list = marker.map(|m| m.list);

    // A story that does not lay out here keeps its box's written height; it
    // fails again where the box is laid out, which reports it.
    let fit = |content: &BoxContent, size: (f64, f64), insets: Insets| {
        fitted_height(content, size, insets, font_cache, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels)
            .unwrap_or(size.1)
    };
    let (mut items, anchored_images, anchored_text_boxes, footnote_ids, endnote_ids) = collect_items(font_cache, paragraph, style_ctx, theme_fonts, table_style_rprs, Some(&fit))?;

    // East Asian refinements (§17.3.1.2/.3/.16/.45) — one post-pass, BEFORE
    // the ParaMeta capture: the splits preserve the concatenated logical text
    // and byte tiling, and the autospace fold touches no text/bytes, so the
    // capture's byte basis is intact.
    apply_east_asian_refinements(&mut items, layout.ea, font_cache, &faces);
    // The explicit codes each item starts under, its items now final.
    crate::wml::bidi::carry_explicits(&mut items);
    if matches!(
        layout.alignment,
        LineAlign::Justify {
            fill: Fill::Distribute,
            ..
        }
    ) {
        part_east_asian(&mut items);
    }
    // Its Arabic words are as long as its lines are broken with.
    if let Some(tatweels) = layout.kashida {
        kashida::lengthen(&mut items, tatweels, font_cache, &faces);
    }
    hold_words(&mut items, layout.ea);

    // A page or column break (§17.3.3.1) inside a cell does nothing in Word
    // (measured). Declared, not measured: a line may wrap at it, so the words
    // beside it are not held together.
    if place == ParaPlace::Cell {
        for item in &mut items {
            if matches!(
                item.break_after,
                BreakAfter::PageBreak | BreakAfter::ColumnBreak
            ) {
                item.break_after = BreakAfter::Allowed;
            }
        }
    }

    // Capture ParaMeta HERE: after collect_items, BEFORE the
    // numbering-marker insert, so `logical_text` shares the exact byte basis of
    // every item's `char_start`/`char_len`. Gated entirely on `Some`; it only
    // writes into `items` where in that text the others stand.
    let para_id = if let Some(cap) = capture {
        crate::wml::select::place_items(&mut items);
        let logical_text = crate::wml::select::logical_text_of(&items);
        // Capture the logical-order runs WITH style HERE,
        // where `items` is live post-`collect_items`, pre-marker-insert, sharing
        // `logical_text`'s exact byte basis. Read-only fold; byte-identical.
        let runs = crate::wml::select::build_para_runs(&items);
        // Anchored-image copy — record the paragraph's ANCHORED
        // images (chart-gated, DISPLAY px) so extractRange can bring a float
        // along when its anchor paragraph is inside the copied range.
        let anchored = crate::wml::select::anchored_image_refs(&anchored_images);
        let numbering = marker.map(crate::wml::select::NumInfo::from_marker);
        let alignment = layout.alignment;
        let base_rtl = layout.base_rtl;
        let location = cap.location.clone();
        Some(cap.register(move |id| crate::wml::select::ParaMeta {
            para_id: id,
            logical_text,
            location,
            alignment,
            base_rtl,
            numbering,
            runs,
            anchored_images: anchored,
        }))
    } else {
        None
    };

    let list_tabs = list.and_then(|l| l.ppr.tabs.as_deref());
    let mut tab_stops = resolve_paragraph_tab_stops(paragraph, style_ctx, default_ppr, list_tabs, default_tab_stop_px);
    // §17.3.1.37 — a custom tab-stop `pos` is measured from the current PAGE
    // (leading text) MARGIN, but the advance/fit walk in `pack_lines` runs in the
    // paragraph's LEADING-EDGE frame (x=0 at the indented text start; see
    // `next_stop`/`bar_xs` doc-comments, which already ASSERT this frame). For an
    // indented paragraph the two frames diverge by the leading indent, so a raw
    // `twips_to_px(pos)` right-tab lands `indent` px too far right and its trailing
    // text (a TOC page number + dot leader) overflows `available` and wraps to the
    // next line. Translate every margin-relative stop into the leading-edge frame
    // by subtracting the leading indent — LEFT for LTR base, RIGHT for RTL base
    // (§17.3.1.37 "left edge for LTR, right edge for RTL"). Stops at or before the
    // leading edge are inert (`next_stop` needs pos > current_x, and x >= 0) so we
    // drop them. Bars are translated too — `bar_xs` re-adds the leading edge, so
    // a margin-frame bar on an indented paragraph would otherwise double-count
    // the indent. Un-indented paragraphs (LEADING == 0, incl.
    // every hdr/ftr default-tab and body tab in the oracle snapshots) are untouched:
    // the two frames coincide, so the render is byte-identical.
    let (leading_indent, _) = layout.side_indents();
    // A hanging first line starts before the leading edge, so stops between
    // its start and the edge are live on it.
    let first_line_start = layout.indent_first_line_px.min(0.0);
    if leading_indent.abs() > 0.5 {
        tab_stops.custom.retain_mut(|(pos, _, _)| { *pos -= leading_indent; *pos > first_line_start + 0.5 });
        for pos in tab_stops.bars.iter_mut() { *pos -= leading_indent; }
        tab_stops.bars.retain(|&pos| pos > 0.5);
    } else {
        tab_stops.custom.retain(|(pos, _, _)| *pos > first_line_start + 0.5);
    }
    // §17.3.1.12: a hanging indent sets an implicit stop at the start indent,
    // where the first line's text after a tab begins. A numbered paragraph's
    // marker already ends there (`marker_slot_width`), so the stop is inert
    // for it: the cursor is not before it.
    if layout.indent_first_line_px < -0.5 && !tab_stops.custom.iter().any(|(pos, _, _)| pos.abs() < 0.5) {
        tab_stops.custom.push((0.0, TabAlignment::Left, TabLeader::None));
        tab_stops.custom.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    // §17.15.1.25: automatic stops are multiples of the default interval
    // measured from the margin, not from this paragraph's indent.
    tab_stops.default_origin = leading_indent;
    tab_stops.edges = TabEdges::of(&layout, content_width);

    if let Some(m) = marker {
        // NOTE: unlike RunStyle::default() (empty font-slot families), this
        // fallback seeds the three family slots with DEFAULT_FONT_FAMILY — those
        // feed shaping/measurement of the empty-para-with-marker line, so they
        // MUST stay explicit before the spread.
        let mut style = items.first().map(|i| RunStyle::clone(&i.style)).unwrap_or_else(|| RunStyle {
            family: DEFAULT_FONT_FAMILY.to_owned(),
            family_east_asia: DEFAULT_FONT_FAMILY.to_owned(),
            family_complex: DEFAULT_FONT_FAMILY.to_owned(),
            ..Default::default()
        });
        // A first item drawn in a symbol substitute face (a leading `w:sym`
        // check box) is not the run's face: the marker takes the base face.
        if let Some(base) = style.line_metrics_family.take() {
            style.family = base;
        }
        // The marker (bullet/number + separator) is padded to its slot;
        // carrying the run's underline/strike across that pad draws a rule under
        // the empty gap before the text — and past it. The marker is not part of
        // the underlined run, so strip text decorations from it.
        style.underline = Underline::None;
        style.strikethrough = false;
        style.double_strike = false;
        // §17.9.24 — the level's OWN rPr formats the numbering text (positive
        // half of the marker-formatting rule). Order is load-bearing: the run-derived
        // decorations were stripped above (the negative half); the
        // level's own u/strike win here. Placed BEFORE the font resolution +
        // shaping below so measurement and the marker slot-width fit all see the
        // overlaid face/size.
        //
        // FLOOR: the marker's BASE formatting remains the first text run's
        // RunStyle clone (above), not Word's paragraph-mark rPr chain —
        // §17.9.24 does not define the base, and changing it is unmeasured pin
        // risk across every numbered fixture for zero corpus evidence. The
        // overlay applies on top of whichever base.
        let ov = &m.rpr;
        if let Some(face) = m.symbol_face {
            // A marker in a symbol font, its text already re-encoded: draw in
            // the face those characters need, sizing the line by the base face
            // (see `wml::symbol_font`). `Base` keeps the run-derived family.
            if let Some(family) = face.family() {
                style.line_metrics_family = Some(std::mem::replace(&mut style.family, family.to_owned()));
            }
        } else if let Some(fam) = ov.family.as_deref() {
            // Resolve through the substitution chain; on total miss (a font
            // with no substitute to fetch, such as OpenSymbol) KEEP the
            // run-derived family and its advance. (No hardcoded font-name
            // set: keep-base-on-miss subsumes it.)
            if let Some(resolved) = try_resolve_font(fam, font_cache) {
                style.family = resolved;
            }
        }
        if let Some(pt) = ov.font_pt { style.font_pt = pt; }
        if let Some(b) = ov.bold { style.bold = b; }
        if let Some(i) = ov.italic { style.italic = i; }
        if let Some(c) = &ov.color {
            style.color = c.clone();
            style.auto_color = false;
        }
        if let Some(u) = ov.underline { style.underline = u; }
        if let Some(s) = ov.strikethrough { style.strikethrough = s; }
        if let Some(d) = ov.double_strike { style.double_strike = d; }
        // §17.9.28 w:suff: a space is part of the marker's text; a tab is the
        // slot computed below; nothing is nothing.
        let suffix_gap = match m.suffix {
            ooxml_wml::types::STLevelSuffix::Space => "\u{00A0}",
            _ => "",
        };
        // §17.9.9: a picture bullet replaces each character of the marker's
        // text with one instance of its picture, the size
        // `PictureBullet::size` gives it at the marker's size; only the
        // suffix is shaped. Declared: the characters counted are the
        // marker's text, its `lvlText` for a bullet and its number for a
        // numbered level.
        let pictures = m.picture.as_ref()
            .map(|pic| (pic, m.text.chars().count(), pic.size(style.font_pt)))
            .filter(|&(_, n, _)| n > 0);
        let marker_text = match pictures {
            Some(_) => suffix_gap.to_owned(),
            None => format!("{}{}", m.text, suffix_gap),
        };
        style.glyph_features = style.glyph_features.for_text(&marker_text);
        let font = font_cache.resolve(
            &style.family,
            if style.bold { 700 } else { 400 },
            style.italic,
        );
        let (marker_advance, marker_cw, shaped) = if let Some(run) = font.and_then(|f| faces.shape_with(&marker_text, f, style.font_pt, style.glyph_features)) {
            // `trailing_ws_advance` counts the baked NBSP suffix gap
            // (char::is_whitespace includes U+00A0), so `cw` is the lvlText
            // glyphs alone.
            let cw = run.total_advance - run.trailing_ws_advance();
            (run.total_advance, cw, Some(run))
        } else {
            // FLOOR: in this no-shaping estimated-width fallback the
            // decoration-extent clamp below uses the estimate (which includes
            // the gap) — decorated-marker extent is only glyph-exact when the
            // font shapes.
            let estimated = marker_text.chars().count() as f64 * pt_to_px(style.font_pt) * 0.5;
            (estimated, estimated, None)
        };
        // The pictures advance the marker as its glyphs would.
        let pictures_width = pictures.map_or(0.0, |(_, n, (w, _))| n as f64 * w);
        let (marker_advance, marker_cw) = (marker_advance + pictures_width, marker_cw + pictures_width);
        // §17.9.7 lvlJc: a centred or end-aligned number begins before the
        // first line's position, so the line does (the tab stops above were
        // resolved from the unshifted position).
        let marker_empty = m.text.is_empty() && !m.suffix_only;
        if !marker_empty {
            layout.indent_first_line_px -= m.jc.lead(marker_cw);
        }
        let marker_width = marker_slot_width(marker_empty, m.suffix, layout.indent_first_line_px, marker_cw, marker_advance, &tab_stops);
        // §17.9.24 scopes the level rPr to the lvlText; the §17.9.28 suff
        // separator is not lvlText and the slot pad is not text at all. When
        // the OVERLAID style decorates the marker, clamp the decoration extent
        // (`content_width`, which the renderer rules over for zero-length
        // sentinel items) to the glyphs so the rule does not run across the
        // space suffix + tab slot. Undecorated markers keep
        // content_width == width (byte-identical to before).
        //
        // Known content_width consumers for a DECORATED marker (all intended):
        // `rules_text_only` (render.rs) keeps a rule to the glyphs; the highlight/
        // run-shading rect (render.rs, filled at content_width) narrows to the
        // glyphs likewise — the marker inherits highlight from its base run
        // clone, and lvlText scoping is the faithful extent for it too;
        // `justify` excludes sentinel items entirely (a marker is never a
        // justification gap-carrier — Word does not stretch the marker slot);
        // the paragraph's minimum content width (content_width.rs) counts the
        // glyphs alone, as it counts no word's trailing space.
        let marker_deco = style.underline != Underline::None
            || style.strikethrough
            || style.double_strike;
        let marker_content_width = if marker_deco { marker_cw } else { marker_width };
        let style = Rc::new(style);
        match pictures {
            // Each picture is as wide as itself, and the last takes the rest
            // of the slot, so the text after them begins where it begins
            // after a glyph. A picture draws no decoration: each item is all
            // content. Like the text marker, they carry no byte span.
            // DEVIATION, declared: a picture draws at its item's left, so in a
            // right-to-left paragraph the last one sits against the text, the
            // slot's room on its right, where a text number has it on its left
            // (§17.9.7).
            Some((pic, n, (w, h))) => {
                let picture_items = (0..n).map(|i| {
                    let width = if i + 1 < n { w } else { marker_width - w * (n - 1) as f64 };
                    Item {
                        image: Some(Box::new(ImageItem { rel_id: pic.key.clone(), width_px: w, height_px: h, room: Room::default(), style: pic.style.clone(), list_marker: true })),
                        style: style.clone(),
                        width,
                        content_width: width,
                        ..Default::default()
                    }
                });
                items.splice(0..0, picture_items);
            }
            None => items.insert(0, Item {
                text: marker_text,
                style,
                width: marker_width,
                content_width: marker_content_width,
                list_number: Some(if layout.base_rtl { marker_width - marker_cw } else { 0.0 }),
                shaped,
                // The numbering marker is synthesized AFTER collect_items, so it
                // carries no logical byte span (default char_start=CHAR_START_SENTINEL);
                // hit snaps to para-start.
                ..Default::default()
            }),
        }
    }

    math::join_text(&mut items);

    // `pack_lines` reorders each finished line into UAX#9 VISUAL order, which
    // the re-pack sites cannot start from (`ParagraphCache::logical`). Keep the
    // pristine logical items for them, but only for paragraphs L2 can actually
    // touch, so the Latin/CJK majority pays one scan and no clone.
    let logical_items = crate::wml::bidi::may_reorder(&items, layout.base_rtl)
        .then(|| items.clone());
    let mut lines = layout.pack(items, content_width, &tab_stops, font_cache);
    let only_ends_section = lines.is_empty() && paragraph.p_pr.as_ref().is_some_and(|p| p.sect_pr.is_some());
    if lines.is_empty() {
        // An empty paragraph is as tall as a line of its mark, which is a
        // character with formatting of its own (§17.3.1.29): the size and the
        // font its `<w:pPr><w:rPr>` gives, else those of the paragraph's style
        // chain and the document's defaults.
        let mut line = LayoutLine::new();
        let no_rpr: Option<Box<ooxml_wml::types::RunProperties>> = None;
        let pm_rprs = collect_paragraph_style_rprs(paragraph, style_ctx);
        let mark_rpr = paragraph.p_pr.as_ref().and_then(|p| p.r_pr.as_ref());
        let font_pt = resolve_mark_size_pt(paragraph, style_ctx);
        let doc_family = mark_rpr
            .and_then(|rpr| rpr.fonts.as_ref())
            .and_then(|f| f.ascii.clone()
                .or_else(|| f.ascii_theme.as_ref()
                    .and_then(|t| theme_fonts.resolve(t)).map(str::to_owned)))
            .or_else(|| resolve_run_option(&no_rpr, &[], &pm_rprs, &[], style_ctx,
                |rpr| rpr.fonts.as_ref().and_then(|f| f.ascii.clone()
                    .or_else(|| f.ascii_theme.as_ref()
                        .and_then(|t| theme_fonts.resolve(t)).map(str::to_owned)))))
            .unwrap_or_else(|| DEFAULT_FONT_FAMILY.to_owned());
        let family = resolve_font_with_fallbacks(&doc_family, font_cache);
        if let Some(font) = font_cache.resolve(&family, 400, false) {
            let m = font_metrics(font, font_pt);
            line.max_ascent = m.ascent;
            line.max_descent = m.descent + crate::effective_line_gap(&m);
        }
        line.max_font_pt = font_pt;
        lines.push(line);
    }
    Ok(ParagraphCache { layout, lines, anchored_images, anchored_text_boxes, frames: Vec::new(), frame_room: 0.0, around: Vec::new(), only_ends_section, footnote_ids, endnote_ids, tab_stops, para_id, logical_items })
}

/// §17.3.1.29 — the paragraph mark's resolved point size: the mark's direct
/// `pPr/rPr` size wins, then the paragraph's run-property style chain (first with
/// a size), then `ctx.default_run_properties`, then `DEFAULT_FONT_PT`. Half-points
/// → points. An empty paragraph's line is as tall as this makes its mark.
fn resolve_mark_size_pt(
    paragraph: &ooxml_wml::types::Paragraph,
    style_ctx: &StyleContext,
) -> f64 {
    let mark_rpr = paragraph.p_pr.as_ref().and_then(|p| p.r_pr.as_ref());
    let pm_rprs = collect_paragraph_style_rprs(paragraph, style_ctx);
    let no_rpr: Option<Box<ooxml_wml::types::RunProperties>> = None;
    mark_rpr
        .and_then(|rpr| rpr.size.as_ref())
        .and_then(|sz| sz.value.parse::<u32>().ok())
        .or_else(|| resolve_run_option(&no_rpr, &[], &pm_rprs, &[], style_ctx,
            |rpr| rpr.size.as_ref().and_then(|sz| sz.value.parse::<u32>().ok())))
        .map(|hp| hp as f64 / 2.0)
        .unwrap_or(DEFAULT_FONT_PT)
}

/// A position's merged outcome while walking the style hierarchy: a text
/// advance stop, or a bar-tab rule (§17.18.84 — draws a line, never advances).
enum MergedStop {
    Stop(TabAlignment, TabLeader),
    Bar,
}

/// The most tab stops read of one `w:tabs`: four times the 64 that Word adds
/// or clears at a time ([MS-DOC] PChgTabsAdd, PChgTabsDel). Every paragraph
/// goes through all of its style's and keeps a list of them, and every line
/// draws those that are bars.
const MAX_TAB_STOPS: usize = 256;

/// Return the paragraph's effective tab-stop chain: the direct `w:tabs` merged
/// over the style-chain tabs, position-keyed so a nearer definition overrides a
/// farther one and a `w:val="clear"` deletes that position. Solves "which stop
/// does a `\t` advance to" for this paragraph, feeding both the custom advance
/// stops and the bar-tab rule positions. Governing spec: §17.3.1.37 tab-stop
/// definition + position-keyed merge/clear (§17.3.1.38).
fn resolve_paragraph_tab_stops(
    paragraph: &ooxml_wml::types::Paragraph,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    list_tabs: Option<&ooxml_wml::types::CTTabs>,
    default_tab_stop_px: f64,
) -> ResolvedTabStops {
    let style_pprs = collect_paragraph_style_chain(paragraph, style_ctx);

    // §17.3.1.38: tab stops are ADDITIVE across the style hierarchy — "tab
    // stops at each level in the style hierarchy are added to each other to
    // determine the full set of tab stops for the paragraph" — keyed by
    // POSITION. Walk base→derived (docDefaults → the list level's own stops
    // → basedOn ancestors → the paragraph's own style → direct pPr; §17.7.2
    // puts numbering between defaults and styles): a stop at an already-seen position
    // OVERRIDES it, a different position ACCUMULATES, and val="clear" REMOVES
    // the inherited stop at its position without rendering itself (§17.18.84:
    // "cleared and shall be removed and ignored when processing").
    // `collect_paragraph_style_chain` returns derived-first, hence `.rev()`.
    let mut merged: std::collections::BTreeMap<i64, MergedStop> = std::collections::BTreeMap::new();
    let sources = default_ppr.and_then(|d| d.tabs.as_deref()).into_iter()
        .chain(list_tabs)
        .chain(style_pprs.iter().rev().filter_map(|ppr| ppr.tabs.as_deref()))
        .chain(paragraph.p_pr.as_ref().and_then(|ppr| ppr.tabs.as_deref()));
    for tab_list in sources {
        for tab in tab_list.tab.iter().take(MAX_TAB_STOPS) {
            let pos_twips: i64 = tab.pos.parse().unwrap_or(0);
            match tab.value {
                ooxml_wml::types::STTabJc::Clear => {
                    merged.remove(&pos_twips);
                }
                ooxml_wml::types::STTabJc::Bar => {
                    merged.insert(pos_twips, MergedStop::Bar);
                }
                _ => {
                    let alignment = match tab.value {
                        ooxml_wml::types::STTabJc::Right | ooxml_wml::types::STTabJc::End => TabAlignment::Right,
                        ooxml_wml::types::STTabJc::Center => TabAlignment::Center,
                        ooxml_wml::types::STTabJc::Decimal => TabAlignment::Decimal,
                        _ => TabAlignment::Left,
                    };
                    let leader = tab.leader.as_ref().map_or(TabLeader::None, |l| match l {
                        ooxml_wml::types::STTabTlc::Dot => TabLeader::Dot,
                        ooxml_wml::types::STTabTlc::Hyphen => TabLeader::Hyphen,
                        ooxml_wml::types::STTabTlc::Underscore => TabLeader::Underscore,
                        ooxml_wml::types::STTabTlc::Heavy => TabLeader::Heavy,
                        ooxml_wml::types::STTabTlc::MiddleDot => TabLeader::MiddleDot,
                        _ => TabLeader::None,
                    });
                    merged.insert(pos_twips, MergedStop::Stop(alignment, leader));
                }
            }
        }
    }

    let mut custom = Vec::new();

    let mut bars = Vec::new();
    for (&pos_twips, stop) in &merged {
        match stop {
            MergedStop::Stop(alignment, leader) => custom.push((twips_to_px(pos_twips), *alignment, *leader)),
            MergedStop::Bar => bars.push(twips_to_px(pos_twips)),
        }
    }
    custom.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    custom.dedup_by(|a, b| (a.0 - b.0).abs() < 0.5);

    ResolvedTabStops {
        custom,
        bars,
        default_interval: default_tab_stop_px,
        default_origin: 0.0,
        edges: TabEdges::default(),
    }
}

// ─── Paragraph-level properties ──────────────────────────────────────────────

/// The space above or below a paragraph (§17.3.1.33), resolved once from its
/// `w:spacing`. How it meets the space of the paragraph next to it is
/// [`paragraph_gap_parts`]'s to say, what is left of it at the edges of a table
/// cell [`Space::at_cell_top`]'s and [`Space::at_cell_bottom`]'s, and at the
/// top of a page [`Space::at_page_top`]'s.
///
/// Next to a table either kind is as tall as between two paragraphs. Declared,
/// not measured: so it is at the top and the bottom of a text box, a header, a
/// footer or a note.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Space {
    /// A number, px: the one `w:before` or `w:after` gives. Automatic spacing
    /// is one too in a document that sets `doNotUseHTMLParagraphAutoSpacing`.
    Fixed(f64),
    /// Automatic spacing (`w:beforeAutospacing`, `w:afterAutospacing`).
    Auto,
}

impl Space {
    /// The space between two paragraphs that are not of one list, px.
    /// Automatic, it is 14 pt, whatever the size of their text and the
    /// document's compatibility mode (measured in Word).
    pub(crate) fn px(self) -> f64 {
        match self {
            Space::Fixed(px) => px,
            Space::Auto => pt_to_px(14.0),
        }
    }

    /// The space above a cell's first paragraph: a number stays and automatic
    /// spacing goes, in a nested table's cells too (measured in Word, in
    /// compatibility modes 12 and 15).
    pub(crate) fn at_cell_top(self) -> Space {
        match self {
            Space::Auto => Space::Fixed(0.0),
            fixed => fixed,
        }
    }

    /// The space below a cell's last paragraph, which is of `list`: as above
    /// its first one, but a list's item keeps automatic spacing there (measured
    /// in Word, in compatibility modes 12 and 15; not in a nested table).
    pub(crate) fn at_cell_bottom(self, list: Option<i64>) -> Space {
        match list {
            Some(_) => self,
            None => self.at_cell_top(),
        }
    }

    /// The space above a paragraph that is the first on its page, px.
    /// Automatic spacing goes, however the page starts. What becomes of a
    /// number depends on that and, after `w:pageBreakBefore`, on the
    /// compatibility mode (measured in Word, in modes 12, 14 and 15).
    ///
    /// Declared, not measured: a document that names no mode does as one in
    /// mode 12, as it does elsewhere, and automatic spacing that is a number
    /// ([`Space::Fixed`]) does as any other.
    pub(crate) fn at_page_top(self, start: PageStart) -> f64 {
        let Space::Fixed(px) = self else { return 0.0 };
        match start {
            PageStart::Section => px,
            PageStart::BreakBefore if crate::legacy_layout() => px,
            PageStart::BreakBefore | PageStart::BreakCharacter => 0.0,
        }
    }
}

/// What starts a page, for the paragraph that is the first on it.
///
/// A page that starts because the one before it is full is not among them: the
/// paragraph's space went to that page, with or without some of its lines, and
/// the next one starts with a line. So it does in Word, for both kinds of space
/// (measured).
#[derive(Clone, Copy, Debug)]
pub(crate) enum PageStart {
    /// The document or a section starts there.
    Section,
    /// The paragraph's own `w:pageBreakBefore` (§17.3.1.23).
    BreakBefore,
    /// A page break character (§17.3.3.1) before it. Declared, not measured: a
    /// column break in the page's last column is one.
    BreakCharacter,
}

/// A physical side of a line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    Left,
    Right,
}

impl Side {
    /// The leading edge of a line: the right in a right-to-left paragraph
    /// (§17.3.1.6).
    pub(crate) fn leading(rtl: bool) -> Self {
        if rtl {
            Self::Right
        } else {
            Self::Left
        }
    }
}

/// A paragraph's alignment (§17.3.1.13) resolved against its direction:
/// every edge here is physical.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LineAlign {
    Left,
    Right,
    Center,
    /// Lines stretched to both edges, the slack shared as `fill` says. A line
    /// that is not stretched sits at `last`, the leading edge.
    Justify {
        last: Side,
        fill: Fill,
    },
}

impl LineAlign {
    /// Resolve `jc` (§17.18.44 ST_Jc) against the paragraph's direction:
    /// `start` is the leading edge, the right in a right-to-left paragraph
    /// (§17.3.1.6), and Transitional `left` and `right` are start and end
    /// (Part 4 §14.11.2).
    pub(crate) fn resolve(jc: STJc, rtl: bool) -> Self {
        let (lead, trail) = if rtl {
            (Self::Right, Self::Left)
        } else {
            (Self::Left, Self::Right)
        };
        let justify = |fill| Self::Justify {
            last: Side::leading(rtl),
            fill,
        };
        match jc {
            // Declared: `numTab` aligns to a list tab the engine does not
            // model; it reads as start.
            STJc::Start | STJc::Left | STJc::NumTab => lead,
            STJc::End | STJc::Right => trail,
            STJc::Center => Self::Center,
            STJc::Both | STJc::LowKashida | STJc::MediumKashida | STJc::HighKashida => {
                justify(Fill::Words)
            }
            STJc::Distribute => justify(Fill::Distribute),
            STJc::ThaiDistribute => justify(Fill::Characters),
        }
    }

    /// Where a line `width` wide starts between the text edges `left` and
    /// `right` when it is not stretched.
    pub(crate) fn x(self, left: f64, right: f64, width: f64) -> f64 {
        let at = |side| match side {
            Side::Left => left,
            Side::Right => right - width,
        };
        match self {
            Self::Left => at(Side::Left),
            Self::Right => at(Side::Right),
            Self::Center => left + (right - left - width) / 2.0,
            Self::Justify { last, .. } => at(last),
        }
    }

    /// Set a line's `items` between the text edges `left` and `right`,
    /// stretched as the alignment says: its text from one edge to the other,
    /// the blank that ends it past them ([`justify`]). One set as the
    /// paragraph's last (`end`) only `distribute` stretches (seen in Word for
    /// the last; the spec does not say). In a line that is not stretched the
    /// space it wraps at hangs past the edge too ([`hang_ending_blank`]), and
    /// spaces typed at a paragraph's end or before a break keep their room.
    /// What sets the line again is kept where its page can still change its
    /// text ([`Unaligned`]). A display equation alone on the line is aligned as
    /// it says instead ([`math::lone_display`]).
    ///
    /// Declared: a line a text-wrapping break ends is stretched even where the
    /// document asks for it not to be (`doNotExpandShiftReturn`, §17.15.3.5),
    /// which is not read.
    pub(crate) fn place(
        self,
        mut items: Vec<Item>,
        left: f64,
        right: f64,
        end: LineEnd,
    ) -> LineSegment {
        math::join_parts(&mut items);
        let display = math::lone_display(&items);
        if let Some(display) = display {
            math::spread_over(&mut items, display.room(right - left));
        }
        let align = display.and_then(|d| d.align).unwrap_or(self);
        let fill = match align {
            Self::Justify { fill, .. } if !end.as_last || fill == Fill::Distribute => Some(fill),
            _ => None,
        };
        let on_page = items.iter().any(Item::text_depends_on_page);
        let measures: Option<Vec<Measure>> = (on_page && (fill.is_some() || end.wraps))
            .then(|| items.iter().map(Measure::of).collect());
        let x_start = match fill.and_then(|fill| justify(&mut items, right - left, fill)) {
            Some(past_left) => left - past_left,
            None => {
                let hung = end.wraps.then(|| hang_ending_blank(&mut items)).flatten();
                let as_typed = || (items.iter().map(|it| it.width).sum(), 0.0);
                let (width, past_left) = hung.unwrap_or_else(as_typed);
                let x = match display {
                    Some(display) => display.x(align, left, right, width),
                    None => align.x(left, right, width),
                };
                x - past_left
            }
        };
        let unaligned = measures.map(|measures| {
            Box::new(Unaligned {
                align,
                end,
                left: left - x_start,
                right: right - x_start,
                measures,
            })
        });
        LineSegment {
            x_start,
            items,
            unaligned,
        }
    }
}

pub(crate) struct ParagraphLayout {
    pub(crate) alignment: LineAlign,
    /// How many tatweels longer its alignment makes a join of each of its
    /// Arabic words, if it does ([`kashida::tatweels`]).
    kashida: Option<f64>,
    /// The indent at the left, px: the start indent (§17.3.1.12), or the
    /// end one in a right-to-left paragraph.
    pub(crate) indent_left_px: f64,
    /// The indent at the right, px: the end indent, or the start one in a
    /// right-to-left paragraph.
    pub(crate) indent_right_px: f64,
    /// The first line's offset from the start indent, px, into the line;
    /// negative where it hangs (§17.3.1.12).
    pub(crate) indent_first_line_px: f64,
    pub(crate) space_before: Space,
    pub(crate) space_after: Space,
    /// The list the paragraph is an item of, by its abstract numbering
    /// definition (§17.9.1), from its own number or its style's; none where
    /// that is 0 (§17.9.18). [`layout_paragraph`] sets it.
    pub(crate) list: Option<i64>,
    /// The text frame its `w:framePr` puts it in, if one does (§17.3.1.11).
    pub(crate) frame: Option<Box<FrameProps>>,
    line_spacing_twips: Option<i64>,
    line_spacing_rule: STLineSpacingRule,
    /// Document line-grid pitch in px this paragraph snaps its lines up to
    /// (§17.6.5). `None` when the section has no grid, the document uses
    /// Far-East layout, `snapToGrid` is off (§17.3.1.32), or it is a table cell.
    grid_pitch_px: Option<f64>,
    pub(crate) contextual_spacing: bool,
    pub(crate) style_id: Option<String>,
    pub(crate) shading_color: Option<String>,
    pub(crate) border_top: Option<Box<BorderEdge>>,
    pub(crate) border_bottom: Option<Box<BorderEdge>>,
    pub(crate) border_left: Option<Box<BorderEdge>>,
    pub(crate) border_right: Option<Box<BorderEdge>>,
    /// §17.3.1.24 `between`: the rule between this paragraph and the next
    /// of the same box.
    pub(crate) border_between: Option<Box<BorderEdge>>,
    pub(crate) page_break_before: bool,
    pub(crate) keep_next: bool,
    /// §17.3.1.6 bidi — RTL paragraph base direction for UAX#9 reordering.
    pub(crate) base_rtl: bool,
    pub(crate) keep_lines: bool,
    pub(crate) widow_control: bool,
    /// East Asian refinement toggles (§17.3.1.2/.3/.16/.45, all default
    /// true), consumed by `apply_east_asian_refinements` post-`collect_items`.
    pub(crate) ea: EaToggles,
}

/// How far a line of `items` starts from its paragraph's start indent, where
/// text would start `indent` from it (§17.3.1.12): not at all if a display
/// equation has the line to itself, whether it is indented further or hangs
/// (measured in Word). Of `items` the line has those up to a break at most.
pub(crate) fn first_line_indent(indent: f64, items: &[Item]) -> f64 {
    let forced = items.iter().position(|it| it.break_after.ends_line());
    let line = forced.map_or(items, |at| &items[..=at]);
    math::lone_display(line).map_or(indent, |_| 0.0)
}

/// A list paragraph's level pPr (§17.9.22), and whether the paragraph names
/// its list itself (a direct `numPr`) rather than through its style.
#[derive(Clone, Copy)]
pub(crate) struct ListPpr<'a> {
    pub(crate) ppr: &'a ooxml_wml::types::CTPPrGeneral,
    pub(crate) direct: bool,
}

/// A paragraph's start indent and first-line offset (twips) by source:
/// `[direct, style chain, document defaults]`.
#[derive(Clone, Copy, Default)]
pub(crate) struct IndentLayers {
    start: [Option<i64>; 3],
    first: [Option<i64>; 3],
}

impl IndentLayers {
    /// The start indent and first-line offset with a list level's indents
    /// (§17.7.2 style hierarchy): direct formatting wins; a list the
    /// paragraph names itself beats its style, a list it has through its
    /// style is beaten by that style; the list beats the document defaults.
    /// Each indent is decided on its own.
    fn with_list(&self, list: Option<(Option<i64>, Option<i64>)>, list_direct: bool) -> (Option<i64>, Option<i64>) {
        let pick = |layers: &[Option<i64>; 3], level: Option<i64>| {
            layers[0]
                .or(if list_direct { level.or(layers[1]) } else { layers[1].or(level) })
                .or(layers[2])
        };
        let (start, first) = list.unwrap_or((None, None));
        (pick(&self.start, start), pick(&self.first, first))
    }
}

impl ParagraphLayout {
    /// The indents at the paragraph's leading and trailing edges (§17.3.1.12):
    /// left and right, or right and left in a right-to-left paragraph
    /// (§17.3.1.6).
    fn side_indents(&self) -> (f64, f64) {
        if self.base_rtl {
            (self.indent_right_px, self.indent_left_px)
        } else {
            (self.indent_left_px, self.indent_right_px)
        }
    }

    /// The sides of the box the paragraph's shading (§17.3.1.31) and borders
    /// (§17.3.1.24) are drawn in, between the text edges `left` and `right`:
    /// its indents, and out to a first line that hangs. Measured in Word in
    /// modes 14 and 15; the mirrored box of a right-to-left paragraph is not
    /// measured.
    pub(crate) fn box_sides(&self, left: f64, right: f64) -> (f64, f64) {
        self.text_edges(left, right, self.indent_first_line_px.min(0.0))
    }

    /// The width between the indents of a paragraph laid out in
    /// `content_width`, before its first-line offset.
    fn text_width(&self, content_width: f64) -> f64 {
        content_width - self.indent_left_px - self.indent_right_px
    }

    /// Break `items`, in logical order, into the paragraph's lines in
    /// `content_width`.
    fn pack(&self, items: Vec<Item>, content_width: f64, tab_stops: &ResolvedTabStops, font_cache: &FontCache) -> Vec<LayoutLine> {
        pack_lines(items, self.text_width(content_width), self.indent_first_line_px, font_cache, tab_stops, self.base_rtl)
    }

    /// The space above the paragraph, px, where it is the first on a page that
    /// starts with `start` ([`Space::at_page_top`]). There is none where `prev`,
    /// the one before it, has its style and it has contextual spacing
    /// (§17.3.1.9).
    pub(crate) fn space_at_page_top(&self, prev: Option<&Self>, start: PageStart) -> f64 {
        if self.contextual_spacing && prev.is_some_and(|p| p.shares_style(self)) {
            return 0.0;
        }
        self.space_before.at_page_top(start)
    }

    fn shares_style(&self, other: &Self) -> bool {
        self.style_id.is_some() && self.style_id == other.style_id
    }

    /// The height a top border takes above the paragraph's first line: its
    /// distance from the text and its width (§17.3.1.42).
    pub(crate) fn border_reserve_top(&self) -> f64 {
        self.border_top.as_ref().map_or(0.0, |b| b.space_px + b.line.band_width())
    }

    /// The height a bottom border takes below the last line (§17.3.1.7).
    pub(crate) fn border_reserve_bottom(&self) -> f64 {
        self.border_bottom.as_ref().map_or(0.0, |b| b.space_px + b.line.band_width())
    }

    /// The layout of a paragraph with no property set.
    pub(crate) fn blank() -> Self {
        Self {
            alignment: LineAlign::Left,
            kashida: None,
            base_rtl: false,
            indent_left_px: 0.0,
            indent_right_px: 0.0,
            indent_first_line_px: 0.0,
            space_before: Space::Fixed(0.0),
            space_after: Space::Fixed(0.0),
            list: None,
            frame: None,
            line_spacing_twips: None,
            line_spacing_rule: STLineSpacingRule::Auto,
            grid_pitch_px: None,
            contextual_spacing: false,
            style_id: None,
            shading_color: None,
            border_top: None,
            border_bottom: None,
            border_left: None,
            border_right: None,
            border_between: None,
            page_break_before: false,
            keep_next: false,
            keep_lines: false,
            widow_control: true,
            ea: EaToggles::default(),
        }
    }

    /// Make each of its lines `height` px tall, whatever they hold.
    pub(crate) fn set_exact_height(&mut self, height: f64) {
        self.line_spacing_rule = STLineSpacingRule::Exact;
        self.line_spacing_twips = Some((height * 15.0).ceil() as i64);
    }

    /// `height`, of a line of the paragraph, with the room its bottom border
    /// needs under the `last` one: a page has to hold the border too, though
    /// not what the spacing adds to the line (measured in Word at 2 lines).
    pub(crate) fn over_border(&self, height: LineHeight, last: bool) -> LineHeight {
        let border = if last { self.border_reserve_bottom() } else { 0.0 };
        LineHeight { needs: height.needs + border, ..height }
    }

    /// Whether `next` continues this paragraph's border box: the same
    /// borders, between rule included, and the same indents (§17.3.1.24).
    fn shares_border_box(&self, next: &Self) -> bool {
        let bordered = self.border_top.is_some() || self.border_bottom.is_some()
            || self.border_left.is_some() || self.border_right.is_some() || self.border_between.is_some();
        bordered
            && self.border_top == next.border_top
            && self.border_bottom == next.border_bottom
            && self.border_left == next.border_left
            && self.border_right == next.border_right
            && self.border_between == next.border_between
            && (self.indent_left_px - next.indent_left_px).abs() < 0.01
            && (self.indent_right_px - next.indent_right_px).abs() < 0.01
    }
}

/// §17.3.1.24: consecutive paragraphs with the same borders share one box.
/// Only the first draws the top border and only the last the bottom;
/// between them the `between` rule, if any, draws as the top of each
/// follower; and a follower's side rules reach up across the gap so the
/// box's sides run unbroken. `layouts` are a run of blocks in order, `None`
/// for a table, which ends a box. Declared: across a page break the sides
/// still reach up, and the box is not closed and reopened.
pub(crate) fn join_border_boxes(mut layouts: Vec<Option<&mut ParagraphLayout>>) {
    let joins: Vec<bool> = (1..layouts.len())
        .map(|i| match (&layouts[i - 1], &layouts[i]) {
            (Some(a), Some(b)) => a.shares_border_box(b),
            _ => false,
        })
        .collect();
    for i in 1..layouts.len() {
        if !joins[i - 1] {
            continue;
        }
        let (before, after) = layouts.split_at_mut(i);
        let (Some(a), Some(b)) = (before[i - 1].as_deref_mut(), after[0].as_deref_mut()) else { continue };
        a.border_bottom = None;
        b.border_top = b.border_between.clone();
        let reach = paragraph_gap(Some(a), b) + b.border_reserve_top();
        for side in [&mut b.border_left, &mut b.border_right].into_iter().flatten() {
            side.reach_up = reach;
        }
    }
}

/// The space between a paragraph and the one before it, and how much of it
/// lies above the lower paragraph's own top edge.
#[derive(Clone, Copy, Default)]
pub(crate) struct ParagraphGap {
    /// The whole gap, from the upper paragraph's space-after and the lower
    /// one's space-before ([`paragraph_gap_parts`]).
    pub total: f64,
    /// The part above the lower paragraph's top edge: the upper paragraph's
    /// space-after. The rest is what the lower one's space-before adds beyond
    /// it, inside the lower paragraph's box. The edge is where Word measures a
    /// `paragraph`-based float from; `FrameCtx::v_span` has the measurement.
    pub above_edge: f64,
    /// The lower paragraph's whole space-before, which is all it has above it
    /// where it opens a balanced column (`wml::balance`).
    pub own: f64,
}

/// The space above `cur` (§17.3.1.33), given the paragraph before it, or none
/// at the top of a story and after a table: the larger of the first's
/// after-spacing and the second's before-spacing, or both together in a
/// document that sets `doNotUseHTMLParagraphAutoSpacing` (Part 4 §14.8.3.15,
/// which names automatic spacing alone; Word adds fixed ones too). Both are
/// measured in Word.
///
/// Automatic spacing counts for nothing between two items of one list, on one
/// level or two; where the other side is a number, that stays (measured in
/// Word, in compatibility modes 12 and 15). Two items are of one list when
/// their numbers share an abstract numbering definition (§17.9.1; measured).
///
/// Each side is dropped when its own paragraph has contextual spacing and the
/// two share a style (§17.3.1.9). Declared, not measured: so it is in a list,
/// and automatic spacing that such a document makes a number ([`Space::Fixed`])
/// stays between items, as any number does.
pub(crate) fn paragraph_gap_parts(prev: Option<&ParagraphLayout>, cur: &ParagraphLayout) -> ParagraphGap {
    let same_style = prev.is_some_and(|p| p.shares_style(cur));
    let one_list = prev.is_some_and(|p| p.list.is_some() && p.list == cur.list);
    let side = |of: &ParagraphLayout, space: Space| match space {
        _ if same_style && of.contextual_spacing => 0.0,
        Space::Auto if one_list => 0.0,
        space => space.px(),
    };
    let after = prev.map_or(0.0, |p| side(p, p.space_after));
    let before = side(cur, cur.space_before);
    let total = if crate::NO_HTML_SPACING.with(|c| c.get()) { after + before } else { after.max(before) };
    ParagraphGap { total, above_edge: after, own: before }
}

/// [`ParagraphGap::total`], for the walks that only advance past the gap.
pub(crate) fn paragraph_gap(prev: Option<&ParagraphLayout>, cur: &ParagraphLayout) -> f64 {
    paragraph_gap_parts(prev, cur).total
}

/// The space below `last` where no paragraph follows it: above a table, and at
/// the end of its story. None where a table is the last block.
pub(crate) fn space_below(last: Option<&ParagraphLayout>) -> f64 {
    last.map_or(0.0, |p| p.space_after.px())
}

impl ParagraphLayout {

    #[allow(clippy::too_many_arguments)] // positional orchestrator args (deferred)
    fn from_resolved(
        paragraph: &ooxml_wml::types::Paragraph,
        style_ctx: &StyleContext,
        default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
        list: Option<ListPpr>,
        table_style_pprs: &[&ooxml_wml::types::CTPPrGeneral],
        section_grid_pitch_px: Option<f64>,
        theme_fonts: &ThemeFonts,
    ) -> Self {
        // Below direct formatting, nearest first (§17.7.2): the paragraph's
        // style chain, its list level's pPr (§17.9.22), the table style's
        // pPr (its conditional regions, then the style itself).
        let chain = collect_paragraph_style_chain(paragraph, style_ctx);
        let tables = || table_style_pprs.iter().copied();
        let style_pprs: Vec<&ooxml_wml::types::CTPPrGeneral> =
            chain.iter().copied().chain(list.map(|l| l.ppr)).chain(tables()).collect();
        // The left and first-line indents keep the list out of the chain: its
        // place among them depends on how the paragraph names its list.
        let indent_pprs: Vec<&ooxml_wml::types::CTPPrGeneral> =
            chain.iter().copied().chain(tables()).collect();

        // East Asian refinement toggles: direct pPr → style chain (first
        // hit, derived-first) → docDefaults → spec default TRUE (§17.3.1.2/.3
        // "assumed to be true"; §17.3.1.16/.45 default on). `check_toggle`
        // handles present-without-val as Some(true).
        let resolve_ea = |direct: Option<bool>,
                          field: fn(
            &ooxml_wml::types::CTPPrGeneral,
        )
            -> &Option<Box<ooxml_wml::types::OnOffElement>>|
         -> bool {
            direct
                .or_else(|| style_pprs.iter().find_map(|ppr| check_toggle(field(ppr))))
                .or_else(|| default_ppr.and_then(|d| check_toggle(field(d))))
                .unwrap_or(true)
        };
        // General on/off toggle (§17.3.1): direct pPr → style chain (first hit,
        // derived-first) → docDefaults (§17.7.2, the bottom of the hierarchy) →
        // per-site default.
        let resolve_ppr_toggle = |direct: Option<bool>,
                                  field: fn(
            &ooxml_wml::types::CTPPrGeneral,
        )
            -> &Option<Box<ooxml_wml::types::OnOffElement>>,
                                  default: bool|
         -> bool {
            direct
                .or_else(|| style_pprs.iter().find_map(|ppr| check_toggle(field(ppr))))
                .or_else(|| default_ppr.and_then(|d| check_toggle(field(d))))
                .unwrap_or(default)
        };
        let direct_ppr = paragraph.p_pr.as_ref();
        let ea = EaToggles {
            auto_space_de: resolve_ea(
                direct_ppr.and_then(|p| check_toggle(&p.auto_space_d_e)),
                |p| &p.auto_space_d_e,
            ),
            auto_space_dn: resolve_ea(
                direct_ppr.and_then(|p| check_toggle(&p.auto_space_d_n)),
                |p| &p.auto_space_d_n,
            ),
            kinsoku: resolve_ea(direct_ppr.and_then(|p| check_toggle(&p.kinsoku)), |p| &p.kinsoku),
            word_wrap: resolve_ea(
                direct_ppr.and_then(|p| check_toggle(&p.word_wrap)),
                |p| &p.word_wrap,
            ),
        };

        // §17.3.1.6 bidi: RTL paragraph base direction (UAX#9 base level).
        let base_rtl = resolve_ppr_toggle(
            direct_ppr.and_then(|p| check_toggle(&p.bidi)),
            |p| &p.bidi,
            false,
        );
        // The explicit justification (direct pPr, then style/default chain)
        // BEFORE the Start fallback — `None` means the paragraph carries no jc.
        let explicit_jc = paragraph.alignment()
            .or_else(|| resolve_ppr_option(&style_pprs, default_ppr, |ppr| {
                ppr.justification.as_deref().map(|j| j.value)
            }));
        let kashida = explicit_jc.and_then(kashida::tatweels);
        let alignment = LineAlign::resolve(explicit_jc.unwrap_or(STJc::Start), base_rtl);

        let start_of = |ind: &ooxml_wml::types::CTInd| -> Option<i64> {
            ind.start.as_deref().or(ind.left.as_deref()).and_then(|s| s.parse().ok())
        };

        let indent_end = paragraph.indent_right()
            .or_else(|| resolve_ppr_indent(&style_pprs, default_ppr, |ind| {
                ind.end.as_deref().or(ind.right.as_deref()).and_then(|s| s.parse().ok())
            }))
            .unwrap_or(0);

        // §17.3.1.12: firstLine and hanging are one setting, the first line's
        // offset from the start indent. The nearest level that sets either
        // decides, and on one element hanging wins ("the firstLine attribute
        // is ignored"). Resolving them apart let a style's firstLine add to a
        // direct hanging.
        let first_line_offset = |ind: &ooxml_wml::types::CTInd| -> Option<i64> {
            ind.hanging.as_deref().and_then(|s| s.parse::<i64>().ok()).map(|h| -h)
                .or_else(|| ind.first_line.as_deref().and_then(|s| s.parse().ok()))
        };
        let direct_ind = paragraph.p_pr.as_ref().and_then(|ppr| ppr.indentation.as_deref());
        let default_ind = default_ppr.and_then(|d| d.indentation.as_deref());
        let indent_layers = IndentLayers {
            start: [
                direct_ind.and_then(start_of),
                resolve_ppr_indent(&indent_pprs, None, start_of),
                default_ind.and_then(start_of),
            ],
            first: [
                direct_ind.and_then(first_line_offset),
                resolve_ppr_indent(&indent_pprs, None, first_line_offset),
                default_ind.and_then(first_line_offset),
            ],
        };
        // A direct `<w:ind w:left="0"/>` (common on numbered headings) still
        // cancels the list's start indent.
        let list_ind = list.and_then(|l| l.ppr.indentation.as_deref());
        let (indent_start, first_line) = indent_layers.with_list(
            list_ind.map(|ind| (start_of(ind), first_line_offset(ind))),
            list.is_some_and(|l| l.direct),
        );
        let (indent_start, first_line) = (indent_start.unwrap_or(0), first_line.unwrap_or(0));
        // The start indent is at the leading edge, the right in a
        // right-to-left paragraph (§17.3.1.6), and Transitional `left` and
        // `right` are start and end (Part 4 §14.3.1.2): measured in Word in
        // compatibility modes 15, 14 and 12. The layout keeps physical sides.
        let (indent_left, indent_right) = if base_rtl {
            (indent_end, indent_start)
        } else {
            (indent_start, indent_end)
        };

        // Each w:spacing attribute inherits on its own: a direct pPr that sets
        // `after` alone still takes `beforeAutospacing` from the style chain.
        let spacings: Vec<&ooxml_wml::types::CTSpacing> = direct_ppr
            .and_then(|ppr| ppr.spacing.as_deref())
            .into_iter()
            .chain(style_pprs.iter().filter_map(|ppr| ppr.spacing.as_deref()))
            .chain(default_ppr.and_then(|d| d.spacing.as_deref()))
            .collect();
        type SpacingAttr = fn(&ooxml_wml::types::CTSpacing) -> Option<&str>;
        // §17.3.1.33: automatic spacing takes the place of the number beside
        // it. Under `doNotUseHTMLParagraphAutoSpacing` it is a number: the
        // specification says 5 pt before and 10 pt after (Part 4 §14.8.3.15).
        //
        // DEVIATION, declared: there Word takes the number beside it (measured
        // in compatibility mode 15). The specification's are `unsaid`, for a
        // file that gives none, which is not measured.
        let space = |number: SpacingAttr, auto: SpacingAttr, unsaid: i64| {
            let auto = spacings.iter().find_map(|s| auto(s).map(crate::on_off)).unwrap_or(false);
            if auto && !crate::NO_HTML_SPACING.with(|c| c.get()) {
                return Space::Auto;
            }
            let number = spacings.iter().find_map(|s| number(s)?.parse().ok());
            Space::Fixed(twips_to_px(number.unwrap_or(if auto { unsaid } else { 0 })))
        };
        let space_before = space(|s| s.before.as_deref(), |s| s.before_autospacing.as_deref(), 100);
        let space_after = space(|s| s.after.as_deref(), |s| s.after_autospacing.as_deref(), 200);

        let frame_prs = style_pprs.iter().rev().filter_map(|ppr| ppr.frame_pr.as_deref())
            .chain(direct_ppr.and_then(|ppr| ppr.frame_pr.as_deref()));

        let line_spacing_twips = paragraph.line_spacing()
            .or_else(|| resolve_ppr_option(&style_pprs, default_ppr, |ppr| {
                ppr.spacing.as_deref().and_then(|s| s.line.as_deref()).and_then(|v| v.parse().ok())
            }));


        let line_spacing_rule = paragraph.line_spacing_rule()
            .or_else(|| resolve_ppr_option(&style_pprs, default_ppr, |ppr| {
                ppr.spacing.as_deref().and_then(|s| s.line_rule)
            }))
            .unwrap_or(STLineSpacingRule::Auto);

        let contextual_spacing = resolve_ppr_toggle(
            direct_ppr.and_then(|p| check_toggle(&p.contextual_spacing)),
            |p| &p.contextual_spacing,
            false,
        );

        // §17.3.1.32: snapToGrid defaults on; a paragraph (or its style) can turn
        // it off to opt this paragraph out of the section's document line grid.
        let snaps_to_grid = resolve_ppr_toggle(
            direct_ppr.and_then(|p| check_toggle(&p.snap_to_grid)),
            |p| &p.snap_to_grid,
            true,
        );
        let grid_pitch_px = if snaps_to_grid { section_grid_pitch_px } else { None };

        // A paragraph with no style of its own has the default one (§17.7.4.17),
        // so two such paragraphs share a style for contextual spacing.
        let style_id = paragraph.p_pr.as_ref()
            .and_then(|ppr| ppr.paragraph_style.as_ref())
            .map(|ps| ps.value.clone())
            .or_else(|| crate::wml::loader::default_paragraph_style_id(style_ctx).map(str::to_owned));

        // The nearest shading element decides, including one that clears.
        let shading_color = match paragraph.p_pr.as_ref().and_then(|ppr| ppr.shading.as_ref()) {
            Some(shd) => theme_fonts.wml_shading(shd),
            None => resolve_ppr_option(&style_pprs, default_ppr, |ppr| {
                ppr.shading.as_ref().map(|shd| theme_fonts.wml_shading(shd))
            })
            .flatten(),
        };

        // §17.3.1.24: each edge inherits on its own, from the paragraph's
        // pBdr, its style chain, then the document defaults; the first that
        // sets the edge decides, a nil there removing it.
        let pbdrs: Vec<&ooxml_wml::types::CTPBdr> = paragraph.p_pr.as_ref()
            .and_then(|ppr| ppr.paragraph_border.as_deref())
            .into_iter()
            .chain(style_pprs.iter().filter_map(|ppr| ppr.paragraph_border.as_deref()))
            .chain(default_ppr.and_then(|d| d.paragraph_border.as_deref()))
            .collect();
        let edge = |get: fn(&ooxml_wml::types::CTPBdr) -> &Option<Box<ooxml_wml::types::CTBorder>>| {
            pbdrs.iter().find_map(|b| get(b).as_deref()).and_then(|b| resolve_border_edge(Some(b), theme_fonts))
        };
        let (border_top, border_bottom, border_left, border_right, border_between) = (
            edge(|b| &b.top), edge(|b| &b.bottom), edge(|b| &b.left), edge(|b| &b.right), edge(|b| &b.between),
        );

        Self {
            alignment,
            kashida,
            indent_left_px: twips_to_px(indent_left),
            indent_right_px: twips_to_px(indent_right),
            indent_first_line_px: twips_to_px(first_line),
            space_before,
            space_after,
            list: None,
            frame: FrameProps::of(frame_prs, base_rtl).map(Box::new),
            line_spacing_twips,
            line_spacing_rule,
            grid_pitch_px,
            contextual_spacing,
            style_id,
            shading_color,
            border_top,
            border_bottom,
            border_left,
            border_right,
            border_between,
            page_break_before: resolve_ppr_toggle(
                direct_ppr.and_then(|p| check_toggle(&p.page_break_before)),
                |p| &p.page_break_before,
                false,
            ),
            keep_next: resolve_ppr_toggle(
                direct_ppr.and_then(|p| check_toggle(&p.keep_next)),
                |p| &p.keep_next,
                false,
            ),
            base_rtl,
            keep_lines: resolve_ppr_toggle(
                direct_ppr.and_then(|p| check_toggle(&p.keep_lines)),
                |p| &p.keep_lines,
                false,
            ),
            widow_control: resolve_ppr_toggle(
                direct_ppr.and_then(|p| check_toggle(&p.widow_control)),
                |p| &p.widow_control,
                true,
            ),
            ea,
        }
    }

    /// The text edges of a line of the paragraph in a box from `left` to
    /// `right`: inside its indents, and `line_indent_extra` further in at its
    /// leading edge, where a first line's offset applies (§17.3.1.12): the
    /// right in a right-to-left paragraph (§17.3.1.6).
    fn text_edges(&self, left: f64, right: f64, line_indent_extra: f64) -> (f64, f64) {
        let (l, r) = if self.base_rtl {
            (0.0, line_indent_extra)
        } else {
            (line_indent_extra, 0.0)
        };
        (left + self.indent_left_px + l, right - self.indent_right_px - r)
    }

    /// Set the `items` of one of the paragraph's lines as its alignment says
    /// ([`LineAlign::place`]), a first line with its indent
    /// ([`first_line_indent`]).
    pub(crate) fn place_line(
        &self,
        items: Vec<Item>,
        page_width_px: f64,
        margin_left_px: f64,
        margin_right_px: f64,
        line_indent_extra: f64,
        end: LineEnd,
    ) -> LineSegment {
        let (left, right) = self.text_edges(
            margin_left_px,
            page_width_px - margin_right_px,
            first_line_indent(line_indent_extra, &items),
        );
        self.alignment.place(items, left, right, end)
    }

    pub(crate) fn available_width(
        &self,
        page_width_px: f64,
        margin_left_px: f64,
        margin_right_px: f64,
        line_indent_extra: f64,
    ) -> f64 {
        let (left, right) = self.text_edges(
            margin_left_px,
            page_width_px - margin_right_px,
            line_indent_extra,
        );
        right - left
    }

    /// How far below the top of a line its text stands, for content that reaches
    /// `max_ascent` over it and `max_descent` under it; `drawing_extra` as for
    /// [`Self::line_height`].
    ///
    /// SEEN IN WORD at 30 pt, where the standard says nothing (§17.3.1.33):
    /// - A line of an exact height has its text at 80 % of that, whatever its
    ///   size: small text has more of the room above it, and large text reaches
    ///   over the top.
    /// - What a least height adds to a line is above its text.
    ///
    /// Deviations, declared: what reaches over a line of an exact height is not
    /// cut off (§17.18.48); a drawing taller than its text hangs from its top;
    /// and the shading and borders of a paragraph take in what a least height
    /// adds above its first line, where Word leaves that outside.
    pub(crate) fn ascent(&self, max_ascent: f64, max_descent: f64, drawing_extra: f64) -> f64 {
        let Some(height) = self.line_spacing_twips.map(twips_to_px) else { return max_ascent };
        match self.line_spacing_rule {
            STLineSpacingRule::Exact if drawing_extra == 0.0 => height * 0.8,
            STLineSpacingRule::AtLeast => max_ascent.max(height - max_descent),
            _ => max_ascent,
        }
    }

    /// The height of a line whose largest font is `max_font_pt` and whose
    /// content is `content_height` tall, `drawing_extra` of that more than a
    /// line of its text (`LayoutLine::drawing_extra`; 0 without a drawing).
    pub(crate) fn line_height(&self, max_font_pt: f64, content_height: f64, drawing_extra: f64) -> LineHeight {
        let font_px = pt_to_px(max_font_pt);
        // Document line grid (§17.6.5): when this paragraph snaps to a line grid,
        // each line occupies at least the grid pitch, so a fixed number of
        // single-spaced lines fits the page (the §17.15.3.1 figure shows the
        // wider spacing). We snap UP to the pitch (`max`), NOT to a whole
        // multiple (`ceil`) — ceil over-inflates lines taller than the pitch
        // (headings) and was empirically wrong. `Exact` line spacing pins the
        // height and overrides the grid, so it is never snapped. `grid_pitch_px`
        // is None when there is no grid, the section uses Far-East layout (Word
        // leaves Latin text at natural spacing then), the paragraph set
        // snapToGrid off, or the line is in a table cell.
        let snap = |lh: f64| match self.grid_pitch_px {
            Some(p) if p > 0.0 => lh.max(p),
            _ => lh,
        };
        // Where nothing names a height the line is single-spaced, as tall as its
        // font has it (measured in Word, in compatibility modes 12 and 15).
        let Some(spacing_twips) = self.line_spacing_twips else {
            let single = if content_height > 0.0 { content_height } else { font_px };
            return LineHeight::whole(snap(single));
        };
        match self.line_spacing_rule {
            STLineSpacingRule::Exact => LineHeight::whole(twips_to_px(spacing_twips)),
            STLineSpacingRule::AtLeast => LineHeight::whole(snap(twips_to_px(spacing_twips).max(content_height))),
            STLineSpacingRule::Auto => {
                let multiplier = (spacing_twips as f64) / 240.0;
                // §17.3.1.33: `line` is 240ths of a *single line height*, and the
                // single line height is the font's NATURAL line height (the
                // tallest run's ascent+descent), not the em square. `content_height`
                // is exactly that (max_ascent+max_descent); fall back to the em
                // only when no font metrics were available (content_height==0).
                // Previously we multiplied the em, making every auto-spaced line
                // ~13% short and accumulating a large vertical shortfall per page.
                let single = if content_height > 0.0 { content_height } else { font_px };
                // The spacing scales one line of TEXT, not what drawings add to
                // it. MEASURED IN WORD at 1.15, 1.5 and 2 lines, with words
                // beside the drawing and without. Declared, not measured: less
                // than one line, and text of several sizes beside a drawing,
                // whose line is taken to be as tall as the largest one's.
                let advance = snap(single * multiplier - drawing_extra * (multiplier - 1.0));
                // Under a line grid, a line needs the grid's pitch at the
                // least. Declared, not measured.
                LineHeight { advance, needs: snap(single).min(advance), ends_section: false }
            }
        }
    }
}

#[cfg(test)]
mod marker_slot_tests {
    use super::{marker_slot_width, ResolvedTabStops};
    use ooxml_wml::types::STLevelSuffix as S;

    /// A hanging indent of 24 px: the first line starts at -24 and the
    /// implicit stop sits at 0; automatic stops every 48 px.
    fn hanging_24() -> ResolvedTabStops {
        ResolvedTabStops {
            custom: vec![(0.0, super::TabAlignment::Left, super::TabLeader::None)],
            bars: Vec::new(),
            default_interval: 48.0,
            default_origin: 0.0,
            edges: super::TabEdges::default(),
        }
    }

    #[test]
    fn a_tab_suffix_runs_to_the_hanging_indent() {
        // "1." (16 px) ends at -8, before the stop at 0: the slot is 24.
        assert_eq!(marker_slot_width(false, S::Tab, -24.0, 16.0, 16.0, &hanging_24()), 24.0);
    }

    #[test]
    fn a_wide_number_jumps_to_the_next_stop() {
        // "Article 10." (40 px) ends at 16, past the hanging indent: the next
        // automatic stop is 48, so the slot is 72.
        assert_eq!(marker_slot_width(false, S::Tab, -24.0, 40.0, 40.0, &hanging_24()), 72.0);
    }

    #[test]
    fn space_and_nothing_suffixes_do_not_pad() {
        assert_eq!(marker_slot_width(false, S::Space, -24.0, 16.0, 20.0, &hanging_24()), 20.0);
        assert_eq!(marker_slot_width(false, S::Nothing, -24.0, 16.0, 16.0, &hanging_24()), 16.0);
    }

    #[test]
    fn empty_marker_takes_no_width() {
        assert_eq!(marker_slot_width(true, S::Tab, -24.0, 16.0, 16.0, &hanging_24()), 0.0);
    }
}

#[cfg(test)]
mod doc_default_toggle_tests {
    use super::*;
    use ooxml_wml::types::{CTPPrGeneral, OnOffElement, Paragraph};

    fn on_off(on: bool) -> Option<Box<OnOffElement>> {
        Some(Box::new(OnOffElement { value: Some(if on { "1" } else { "0" }.into()), ..Default::default() }))
    }

    /// §17.7.2: document defaults are the bottom of the style hierarchy, so an
    /// on/off paragraph property set in pPrDefault applies to every paragraph
    /// that does not override it.
    #[test]
    fn doc_default_on_off_paragraph_properties_apply() {
        let defaults = CTPPrGeneral {
            widow_control: on_off(false),
            keep_next: on_off(true),
            keep_lines: on_off(true),
            ..Default::default()
        };
        let ctx = StyleContext::default();
        let layout = ParagraphLayout::from_resolved(&Paragraph::default(), &ctx, Some(&defaults), None, &[], None, &ThemeFonts::empty());
        assert!(!layout.widow_control, "pPrDefault widowControl val=0");
        assert!(layout.keep_next, "pPrDefault keepNext");
        assert!(layout.keep_lines, "pPrDefault keepLines");

        let none = ParagraphLayout::from_resolved(&Paragraph::default(), &ctx, None, None, &[], None, &ThemeFonts::empty());
        assert!(none.widow_control && !none.keep_next, "absent everywhere: the site defaults");
    }
}

#[cfg(test)]
mod line_height_tests {
    use super::*;

    /// A `ParagraphLayout` with the given line spacing and nothing else, so we
    /// can exercise `line_height` in isolation.
    fn para(line_spacing_twips: Option<i64>, rule: STLineSpacingRule) -> ParagraphLayout {
        ParagraphLayout { line_spacing_twips, line_spacing_rule: rule, ..ParagraphLayout::blank() }
    }

    /// The text of a line of an exact height stands at 80 % of it, whatever its
    /// size, but a tall drawing hangs from its top. A least height adds its room
    /// above the text, and other lines go by their font.
    #[test]
    fn a_lines_text_stands_where_its_height_puts_it() {
        let exact = para(Some(600), STLineSpacingRule::Exact); // 30pt = 40px
        assert_eq!(exact.ascent(10.0, 3.0, 0.0), 32.0);
        assert_eq!(exact.ascent(90.0, 20.0, 0.0), 32.0);
        assert_eq!(exact.ascent(90.0, 3.0, 50.0), 90.0);
        let least = para(Some(600), STLineSpacingRule::AtLeast);
        assert_eq!(least.ascent(10.0, 3.0, 0.0), 37.0);
        assert_eq!(least.ascent(90.0, 20.0, 0.0), 90.0);
        assert_eq!(para(Some(600), STLineSpacingRule::Auto).ascent(10.0, 3.0, 0.0), 10.0);
        assert_eq!(para(None, STLineSpacingRule::Exact).ascent(10.0, 3.0, 0.0), 10.0);
    }

    /// 1.15 spacing (line=276) adds 0.15 of a line's text, never of its
    /// drawing: 2.7 px to a line 618.8 px tall for its drawing with text 18 px
    /// tall (and not 92.9, a Word-calibrated over-count), and 90 px beside text
    /// 600 px tall.
    #[test]
    fn auto_spacing_scales_the_text_beside_a_drawing() {
        let p = para(Some(276), STLineSpacingRule::Auto);
        for (line, text, want) in [(618.8, 18.0, 621.5), (618.8, 600.0, 708.8)] {
            let lh = p.line_height(11.0, line, line - text).advance;
            assert!((lh - want).abs() < 1e-6, "{line} tall, text {text}: got {lh}, want {want}");
        }
    }

    #[test]
    fn auto_spacing_scales_text_only_lines() {
        // Wider and narrower than one line (1.15 and 0.8).
        for line in [276, 192] {
            let p = para(Some(line), STLineSpacingRule::Auto);
            let lh = p.line_height(12.0, 20.0, 0.0).advance;
            assert!((lh - 20.0 * line as f64 / 240.0).abs() < 1e-6, "{line}/240: {lh}");
        }
    }

    /// With no line rule, a line is as tall as what it holds, a drawing or not.
    #[test]
    fn no_explicit_spacing_takes_the_content_as_it_is() {
        let p = para(None, STLineSpacingRule::Auto);
        let lh = p.line_height(11.0, 568.0, 550.0).advance;
        assert!((lh - 568.0).abs() < 1e-6, "got {lh}");
    }

    /// With no line rule, a line is as tall as with one of a single line, however
    /// small its font is.
    #[test]
    fn no_explicit_spacing_is_single_spacing() {
        let absent = para(None, STLineSpacingRule::Auto);
        let single = para(Some(240), STLineSpacingRule::Auto);
        for (pt, height) in [(8.0, 12.27), (12.0, 18.4), (12.0, 20.0)] {
            let lh = absent.line_height(pt, height, 0.0).advance;
            assert!((lh - height).abs() < 1e-6, "{pt} pt: {lh}");
            assert_eq!(lh, single.line_height(pt, height, 0.0).advance);
        }
    }

    #[test]
    fn doc_grid_snaps_short_lines_up_to_pitch_but_not_taller_ones() {
        // §17.6.5: a snapped line occupies at least the grid pitch. A short body
        // line (18.8px) snaps up to the 24px (18pt) pitch; a heading (28.8px,
        // already taller) is left alone — NOT ceil'd to 48px.
        let mut p = para(Some(288), STLineSpacingRule::Auto);
        p.grid_pitch_px = Some(24.0);
        let body = p.line_height(10.5, 15.6, 0.0).advance; // 15.6 × 1.2 = 18.72 → snap to 24
        assert!((body - 24.0).abs() < 0.5, "short body line should snap to pitch, got {body}");
        let heading = p.line_height(18.0, 24.0, 0.0).advance; // 24 × 1.2 = 28.8, taller than pitch
        assert!((heading - 28.8).abs() < 0.5, "heading should keep its height, got {heading}");
        // A page that ends with the body line has to hold its whole pitch.
        let body = p.line_height(10.5, 15.6, 0.0);
        assert!(!body.overflows(0.0, 24.0) && body.overflows(0.0, 23.0));
    }

    #[test]
    fn doc_grid_does_not_override_exact_line_spacing() {
        // Exact spacing pins the height; the grid must not touch it (§17.6.5).
        let mut p = para(Some(200), STLineSpacingRule::Exact); // 10pt = 13.33px
        p.grid_pitch_px = Some(24.0);
        let lh = p.line_height(10.0, 13.0, 0.0).advance;
        assert!((lh - twips_to_px(200)).abs() < 1e-6, "exact spacing must ignore grid: {lh}");
    }
}

/// The paragraph's style and its `basedOn` ancestors, nearest first. A
/// paragraph with no pStyle starts from the document's default paragraph
/// style (§17.7.4.17). At most 20 styles, so a `basedOn` cycle ends.
pub(crate) fn paragraph_style_chain<'a>(
    paragraph: &ooxml_wml::types::Paragraph,
    ctx: &'a StyleContext,
) -> Vec<&'a ooxml_wml::types::Style> {
    let style_id = paragraph.p_pr.as_ref()
        .and_then(|ppr| ppr.paragraph_style.as_ref())
        .map(|ps| ps.value.as_str());
    style_chain(ctx, style_id.unwrap_or(DEFAULT_PARAGRAPH_STYLE_KEY))
}

/// A style and the styles it is based on (§17.7.4.3), nearest first. Bounded,
/// so a basedOn cycle ends.
pub(crate) fn style_chain<'a>(ctx: &'a StyleContext, style_id: &str) -> Vec<&'a ooxml_wml::types::Style> {
    let mut current_id = style_id.to_owned();
    let mut result = Vec::new();
    while result.len() < 20 {
        let Some(style) = ctx.style(&current_id) else { break };
        result.push(style);
        match style.based_on.as_ref() {
            Some(base) => current_id = base.value.clone(),
            None => break,
        }
    }
    result
}

pub(crate) fn collect_paragraph_style_chain<'a>(
    paragraph: &ooxml_wml::types::Paragraph,
    ctx: &'a StyleContext,
) -> Vec<&'a ooxml_wml::types::CTPPrGeneral> {
    paragraph_style_chain(paragraph, ctx).into_iter().filter_map(|s| s.p_pr.as_deref()).collect()
}

pub(crate) fn collect_paragraph_style_rprs<'a>(
    paragraph: &ooxml_wml::types::Paragraph,
    ctx: &'a StyleContext,
) -> Vec<&'a ooxml_wml::types::RunProperties> {
    paragraph_style_chain(paragraph, ctx).into_iter().filter_map(|s| s.r_pr.as_deref()).collect()
}

fn resolve_ppr_option<T>(
    style_pprs: &[&ooxml_wml::types::CTPPrGeneral],
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    accessor: impl Fn(&ooxml_wml::types::CTPPrGeneral) -> Option<T>,
) -> Option<T> {
    for ppr in style_pprs {
        if let val @ Some(_) = accessor(ppr) {
            return val;
        }
    }
    default_ppr.and_then(accessor)
}

fn resolve_ppr_indent<T>(
    style_pprs: &[&ooxml_wml::types::CTPPrGeneral],
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    accessor: impl Fn(&ooxml_wml::types::CTInd) -> Option<T>,
) -> Option<T> {
    for ppr in style_pprs {
        if let Some(ind) = ppr.indentation.as_deref() {
            if let val @ Some(_) = accessor(ind) {
                return val;
            }
        }
    }
    if let Some(ind) = default_ppr.and_then(|d| d.indentation.as_deref()) {
        return accessor(ind);
    }
    None
}
