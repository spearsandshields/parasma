//! Render-walk leaves (§17 paint) — text-box layout/render, per-line canvas
//! painting, and page-field substitution.
//!
//! These are pure free fns over `&dyn Painter`; they are NOT routed through
//! `PaintCtx` (`render_line` calls `p.paint_glyph_run` directly for each glyph
//! run). The
//! `render_page` `#[wasm_bindgen]` method stays in `lib.rs`: its body has heavy
//! inline canvas drawing (page borders, table cell fill/border, column
//! separators) that reads `self` fields and
//! is not a clean free-fn lift. `substitute_page_text` rewrites a `PagedLine`'s
//! page-dependent fields and note marks once the pages are known (the layout's
//! post-loop pass). `layout_text_box` is a layout helper (it places a text
//! box's story) that pairs with `render_text_box`, so it lives here too, with
//! `layout_inline_text_boxes`, which every host of a paragraph's layout calls
//! to fill the text boxes set in the paragraph.

use std::collections::HashMap;
use std::rc::Rc;

use wasm_bindgen::JsValue;
use web_sys::ImageBitmap;

use ooxml_wml::ext::StyleContext;
use ooxml_wml::types::CTTxbxContent;

use crate::chart::ChartPaint;
use crate::engine::border::{stroke_styled, wave_span, EdgeSide};
use crate::engine::fonts::{resolve_font_with_fallbacks, FaceCache, FontCache, ShapedRun, ThemeFonts, DEFAULT_FONT_FAMILY};
use crate::engine::geom::Insets;
use crate::engine::images::{draw_picture, PictureStyle};
use crate::engine::shape::Painted;
use crate::engine::text_body::Upright;
use crate::engine::text_lines::letters;
use crate::engine::transform::{Transform, Xywh};
use crate::engine::paint::{
    GlyphFeatures, Kerning, Painter, RunStyle, Underline, SECOND_LINE_PX, STRIKE_RISE, UNDERLINE_DROP,
};
use crate::engine::units::pt_to_px;
use crate::wml::drawing::{is_layout_control, BoxContent, GroupMember, TextBoxAnchor, TextBoxFrame};
use crate::wml::linked::Part;
use crate::wml::linebreak::{change_style, measure_item_text, DrawnMark, Item, PageFields, CHAR_START_SENTINEL, OPEN_COMMENT_IDS};
use crate::wml::numbering::NumberingLevelDef;
use crate::engine::vml::VmlTextPath;
use crate::wml::page::{
    AnchoredImageLayout, FittedTextPath, PagedLine, PagedTableCell, PagedTableRow, PlacedDrawing, PlacedStory,
    PositionedTextBox, StoryFloats,
};
use crate::wml::paragraph::{ParagraphCache, TabLeader};
use crate::wml::select::byte_to_x_local;
use crate::wml::story::{layout_story, position_story, StoryCache};
use crate::wml::turned::TextFlow;
use crate::DEFAULT_TEXT_COLOR;

/// How much of a tab a leader fills, px, at most: as much as four of the
/// widest pages Word has (22 inches), from where the tab starts.
const MAX_LEADER_PX: f64 = 4.0 * 22.0 * 96.0;

/// How many leader glyphs (§17.3.1.37 `w:leader`) to paint into a tab `width`
/// px wide, set in a run of `font_pt` points.
///
/// The malformed input this guards is `<w:sz w:val="0"/>`. §17.3.2.38 requires
/// the opposite — *"Specifies a positive measurement specified in half-points
/// (1/144 of an inch)"* — so a zero (or negative) font size is NOT conformant
/// and carries no size a leader can be measured in. But nothing rejects it on
/// the way in, and the old expression `(width / char_width).floor() as usize`
/// then evaluated `width / 0.0` = `+inf`, whose `as usize` cast SATURATES to
/// `usize::MAX`, and the caller's `leader_ch.repeat(count)` aborted the process
/// trying to allocate it. (Float→int saturation is not an overflow check, so
/// this bit identically in debug and release, on the PAINT path.)
///
/// Three bounds, none of them a clamp on a document value:
///
/// * **Zero-or-negative glyph advance ⇒ no leader.** This is arithmetic, not a
///   chosen limit: a glyph that advances 0 px never reaches the end of the tab,
///   so no count fills it. Painting nothing is also exactly what the rest of a
///   0pt run paints.
/// * **At most one glyph per pixel of the tab.** ECMA-376 bounds neither the
///   leader run nor the tab that holds it (`w:tab/@w:pos` is
///   `ST_SignedTwipsMeasure`, §17.3.1.37 states no maximum), so there is no
///   spec number to cite and none is invented. The bound is the geometry the
///   glyphs are painted into: the run fills a box `width` px wide, and two
///   glyphs cannot occupy the same pixel of it, so beyond `width` glyphs the
///   extra ones add nothing that resolves on the surface. This can only bind
///   when the leader glyph advance is under 1 px — i.e. a font below ~2.1 pt —
///   because for any larger font `floor(width / char_width) ≤ width` already.
///   Every leader in a normally-sized run is therefore untouched, and the
///   allocation is bounded by the tab's own width rather than by the font size.
///
/// * **No longer than [`MAX_LEADER_PX`].** The tab's `width` comes from an
///   unvalidated `w:tab/@w:pos`, and a position of a thousand million would
///   ask for a string of tens of millions of dots.
fn tab_leader_count(width: f64, font_pt: f64) -> usize {
    let char_width = pt_to_px(font_pt) * 0.35;
    // A non-finite tab width or glyph advance refuses outright rather than
    // saturating the `as usize` cast, which is what produced `usize::MAX`.
    if !char_width.is_finite() || char_width <= 0.0 || !width.is_finite() || width <= 0.0 {
        return 0;
    }
    let width = width.min(MAX_LEADER_PX);
    // `width.ceil()` is finite, so the `min` is finite whatever the division did.
    //
    // DECLARED DEVIATION from §17.3.1.37, which says a leader "shall be repeated
    // as required to completely fill the tab spacing". The one-glyph-per-pixel
    // ceiling binds only when the glyph advance is BELOW 1px — i.e. below ~2.14pt
    // (`w:sz` ≤ 4, since sz is integer half-points), where a leader would need
    // more dots than the tab has pixels to render them in. There the leader stops
    // short of its stop: at `w:sz w:val="4"` with `w:pos="9000"`, 482 dots become
    // 450, a ~30px shortfall on sub-2pt text that is already unreadable.
    // Accepted deliberately: the alternative is an allocation whose size is set by
    // the ratio of two document-controlled values rather than by page geometry.
    // At every real body size the ceiling cannot bind — `floor(width/advance)` is
    // already ≤ width once the advance is ≥ 1px — which the tests pin.
    let count = (width / char_width).floor().min(width.ceil());
    if count >= 1.0 {
        count as usize
    } else {
        0
    }
}

/// Rewrite the items whose text depends on the page: page-dependent fields
/// with `fields`' values, and footnote marks with their marks on this page
/// (a per-page numbering, `wml::notes::mark_on_page`), whose footnotes are
/// `foot_ids`.
pub(crate) fn substitute_page_text(
    line: &mut PagedLine,
    fields: &PageFields,
    foot_ids: &[i64],
    font_cache: &FontCache,
) {
    substitute_item_text(line, font_cache, |item| {
        if let Some(code) = item.field {
            fields.text(code)
        } else {
            crate::wml::notes::mark_on_page(item.footnote_id?, foot_ids)
        }
    });
}

/// Apply `f` to every line of a story: its lines, its table cells' lines, and
/// those of every text box set in one of them or among its `floats`, at any
/// depth. The body's page pass uses it so a field in a text box takes the
/// page's value as one in the text does.
pub(crate) fn for_each_story_line(
    lines: &mut [PagedLine],
    rows: &mut [PagedTableRow],
    floats: &mut StoryFloats,
    f: &mut dyn FnMut(&mut PagedLine),
) {
    let cell_lines = rows.iter_mut().flat_map(|r| &mut r.cells).flat_map(|c| &mut c.lines);
    for line in lines.iter_mut().chain(cell_lines) {
        f(line);
        for tb in line.segments.iter_mut().flat_map(|s| &mut s.items).filter_map(|i| i.text_box.as_mut()) {
            for_each_story_line(&mut tb.lines, &mut tb.rows, &mut tb.floats, f);
        }
    }
    for tb in floats.boxes_mut() {
        for_each_story_line(&mut tb.lines, &mut tb.rows, &mut tb.floats, f);
    }
}

/// Give each item of `line` the text `text_of` returns for it, re-measured,
/// and align the segments that changes: one that is stretched or wraps is
/// aligned again between the same edges, from the measures it had before
/// ([`LineAlign::place`]); any other keeps its right edge or its middle where
/// that is the line's.
///
/// [`LineAlign::place`]: crate::wml::paragraph::LineAlign::place
fn substitute_item_text(line: &mut PagedLine, font_cache: &FontCache, text_of: impl Fn(&Item) -> Option<String>) {
    // Shaping scope — one built face per (font, line) for the re-measures below.
    let faces = FaceCache::new();
    let content_left = line.content_left;
    let content_right = line.content_right;
    for seg in &mut line.segments {
        let changes = |item: &Item| text_of(item).filter(|text| *text != item.text);
        let texts: Vec<Option<String>> = seg.items.iter().map(changes).collect();
        if texts.iter().all(Option::is_none) {
            continue;
        }
        let old_total: f64 = seg.items.iter().map(|i| i.width).sum();
        let unaligned = seg.unaligned.take().map(|kept| {
            for (item, measure) in seg.items.iter_mut().zip(kept.measures) {
                measure.put_back(item);
            }
            let (left, right) = (seg.x_start + kept.left, seg.x_start + kept.right);
            (kept.align, left, right, kept.end)
        });
        for (item, text) in seg.items.iter_mut().zip(texts) {
            let Some(text) = text else { continue };
            // A wider result (e.g. "11" vs the cached "1") must update the
            // item width, or following items (the " | Page" separator) get
            // positioned at the stale one-digit advance and overlap it.
            (item.width, item.content_width, item.shaped) =
                measure_item_text(&text, &mut item.style, font_cache, &faces);
            item.text = text;
            // Declared: an Arabic word a field sets here has no kashida.
            item.join = None;
        }
        if let Some((align, left, right, end)) = unaligned {
            *seg = align.place(std::mem::take(&mut seg.items), left, right, end);
            continue;
        }
        // Re-align the segment for the width delta so a right-aligned (or
        // centered) footer keeps its edge instead of overflowing the margin.
        let delta = seg.items.iter().map(|i| i.width).sum::<f64>() - old_total;
        if delta.abs() > 0.001 {
            let old_right = seg.x_start + old_total;
            let old_middle = seg.x_start + old_total / 2.0;
            let near = |a: f64, b: f64| (a - b).abs() < 1.0;
            if near(old_right, content_right) {
                seg.x_start -= delta; // right-aligned
            } else if near(old_middle, (content_left + content_right) / 2.0) {
                seg.x_start -= delta / 2.0; // centered
            }
        }
    }
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Paint one picture, inline or floating, into its frame: a chart, or a
/// bitmap or a metafile through [`draw_picture`] with its crop, opacity and
/// outline. A chart that can't be drawn shows the fallback picture its part
/// carries (stored under the same key), else the placeholder.
pub(crate) fn paint_picture(
    p: &dyn Painter,
    key: &str,
    frame: Xywh,
    style: Option<&PictureStyle>,
    charts: &ChartPaint,
) -> Result<(), JsValue> {
    // A chart is not a `pic:pic`: it draws itself, and its style holds only
    // how the groups that hold it turn it.
    if charts.charts.contains_key(key) && Transform::of_style(style).paint(p, frame, || Ok(charts.paint(p, key, frame)))? {
        return Ok(());
    }
    draw_picture(p, key, frame, style)
}

/// How deeply text boxes nest and still have their content laid out: a box,
/// and a box inside it. A box's content is a story, and a story's paragraphs
/// and cells lay out the boxes set in their lines, so without a limit a chain
/// of boxes inside boxes would recurse as deep as the document nests them.
///
/// Declared, a lenience: a `txbxContent` inside another one makes the
/// document non-conformant (§20.4.2.38 for DrawingML; Part 4 §14.9.1.1 for
/// VML), so the spec gives nested boxes no meaning at all. One level is
/// tolerated and drawn; a box nested deeper draws its frame but not its
/// content. Word has not been measured on nested boxes.
pub(crate) const TEXT_BOX_DEPTH_LIMIT: usize = 2;

thread_local! {
    /// How many text boxes the layout is inside of right now
    /// ([`box_story`] counts itself in and out).
    static TEXT_BOX_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The width the story of a text box `width_px` wide is laid out at, between
/// its left and right `insets`: 10 px where they leave less.
pub(crate) fn inner_width(width_px: f64, insets: Insets) -> f64 {
    (width_px - insets.left - insets.right).max(10.0)
}

/// The story a text box holds whose text runs by `flow`, laid out in a frame
/// `width_px` wide, between its left and
/// right `insets`, one text box deeper than the layout is; `None` for a box
/// nested past [`TEXT_BOX_DEPTH_LIMIT`], which lays out nothing.
#[allow(clippy::too_many_arguments)] // positional orchestrator args (deferred)
fn box_story(
    raw: &CTTxbxContent,
    flow: TextFlow,
    width_px: f64,
    insets: Insets,
    font_cache: &FontCache,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<Option<StoryCache>, JsValue> {
    let depth = TEXT_BOX_DEPTH.with(|d| d.get());
    if depth >= TEXT_BOX_DEPTH_LIMIT {
        return Ok(None);
    }
    TEXT_BOX_DEPTH.with(|d| d.set(depth + 1));
    let story = layout_story(
        &raw.block_content, font_cache, inner_width(width_px, insets), style_ctx, default_ppr,
        default_tab_stop_px, theme_fonts, numbering_levels, None, None,
    );
    // Counted out before an error returns, so a failed box leaves no depth behind.
    TEXT_BOX_DEPTH.with(|d| d.set(depth));
    story.map(|mut story| {
        if flow.is_on_end() {
            story.keep_drawings_upright(flow, inner_width(width_px, insets), font_cache);
        }
        Some(story)
    })
}

/// How tall a text box that fits its text is, from what it holds, its size as
/// written and its insets: [`fitted_height`], with what the paragraph that
/// holds the box is laid out with. Where nothing is laid out there is none,
/// and such a box keeps its written size.
pub(crate) type FitToText<'a> = &'a dyn Fn(&BoxContent, (f64, f64), Insets) -> f64;

/// The size of a shape that fits its text, from its `written` size, the insets
/// of its text and where its outline lets the text stand at that size (`room`,
/// [`Outline::text`](crate::engine::geom::Outline::text)). The rectangle of the
/// text gets as tall as [`fitted_height`] makes a box, and the shape keeps its
/// proportion to it: an oval is two fifths taller.
///
/// Declared, not measured: that Word does so. The rectangle fits the text
/// exactly where its sides are shares of the sides of the shape, as in an oval
/// or a triangle, and where the shape was written as tall as its text needs. In
/// another one, such as a rounded rectangle that grows, it can be a little
/// taller or lower than the text.
pub(crate) fn fitted_size(fit: FitToText, content: &BoxContent, written: (f64, f64), insets: Insets, room: Insets) -> (f64, f64) {
    let (width, height) = written;
    let around = room.top + room.bottom;
    let text = fit(content, written, insets.inside(room, width)) - around;
    (width, if around > 0.0 { text * height / (height - around) } else { text })
}

/// How tall a text box written `size` px, what it holds, `raw`, inside its
/// `insets`, is once it fits its text (Part 4 §19.1.2.22
/// `mso-fit-shape-to-text`, "the shape stretches to fit the text"; the same
/// box's DrawingML form says `a:spAutoFit`, §21.1.2.1.4): as tall
/// as its story and its top and bottom insets, taller or shorter than
/// written, so none of its text is cut and no room is left below it; its
/// width as written. Its host measures it where it reads the box, before the
/// box is placed, wrapped around and painted, which all take the fitted
/// size; laying the story out leaves the open comment ranges as it found
/// them. A box nested too deep to lay its story out keeps its written height,
/// and so does one of a chain of linked boxes, but for the last, which is as
/// tall as the part of the story it is left (`wml::linked`).
///
/// MEASURED IN WORD, by page counts: a floating box takes its text's height
/// where the page is laid out, growing past its written height and shrinking
/// below it, and text wraps around the fitted box.
///
/// Declared, not measured: a box set in the line fits its text as a floating
/// one does, and its line with it.
#[allow(clippy::too_many_arguments)] // positional orchestrator args (deferred)
pub(crate) fn fitted_height(
    raw: &BoxContent,
    (width_px, height_px): (f64, f64),
    insets: Insets,
    font_cache: &FontCache,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<f64, JsValue> {
    let lay = |raw: &CTTxbxContent, width_px, insets| box_story(
        raw, TextFlow::default(), width_px, insets, font_cache, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels,
    );
    let text_height = match raw {
        BoxContent::Story(raw) => {
            let open = OPEN_COMMENT_IDS.with(|c| c.borrow().clone());
            let story = lay(raw, width_px, insets);
            OPEN_COMMENT_IDS.with(|c| *c.borrow_mut() = open);
            story?.map(|story| story.total_height)
        }
        BoxContent::Linked(link) if link.is_last() => link.part(font_cache, &lay)?.map(|part| part.height),
        BoxContent::Linked(_) | BoxContent::Group(_) | BoxContent::TextPath { .. } => None,
    };
    Ok(text_height.map_or(height_px, |text| insets.top + text + insets.bottom))
}

/// Lay out the content of each text box, shape, group or canvas set in a
/// paragraph (§20.4.2.38, §20.4.2.39, §20.4.2.41), in its frame. Every host of a paragraph's layout
/// calls it on the cache it gets back (the body, a story, a table cell), so a
/// box draws its text wherever its line is: in a header, a footer, a note, a
/// cell or another box. A box's frame size is fixed when its item is made, so
/// filling it moves nothing around it.
///
/// The boxes of both copies of the paragraph are filled: its laid `lines`,
/// and the logical-order `logical_items` that a paragraph bidi reordering can
/// touch keeps for the whole-paragraph re-packs (around floats, across
/// unequal columns), which build their lines from those items. Such a box is
/// laid out once for each copy.
pub(crate) fn layout_inline_text_boxes(
    cache: &mut ParagraphCache,
    font_cache: &FontCache,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<(), JsValue> {
    let laid = cache.lines.iter_mut().flat_map(|l| l.items.iter_mut());
    for item in laid.chain(cache.logical_items.iter_mut().flatten()) {
        let Some(tb) = item.text_box.as_mut() else { continue };
        if let Some(raw) = tb.raw.take() {
            let content = layout_text_box(
                Some(&raw), tb.width_px, tb.height_px, &tb.frame, font_cache, style_ctx,
                default_ppr, default_tab_stop_px, theme_fonts, numbering_levels,
            )?;
            (tb.lines, tb.rows, tb.floats) = (content.lines, content.rows, content.floats);
        }
    }
    Ok(())
}

// Positional orchestrator args; struct-ification deferred to a dedicated pass.
#[allow(clippy::too_many_arguments)]
/// Lay out what a text box holds. A story (§20.4.2.38) goes inside its frame
/// as a header lays out its band (`wml::story`): between the left and right
/// margins, starting below the top margin, and moved down within the space
/// the margins leave when the frame anchors it to the centre or bottom
/// (§20.4.2.22). Content taller than that space starts at the top margin, or
/// overflows upward when bottom-anchored; the paint clips it to the box. Seen in
/// Word when centred; declared, not measured, at the bottom, and in an outline
/// with a text rectangle of its own (§20.1.9.22), where centred text too tall for
/// that keeps its middle until it reaches the top margin of the frame. A linked
/// box (§20.4.2.34) does so
/// with its part of the story it shares (`wml::linked`). A group's or a canvas's
/// members ([`GroupMember`]) stand where they are, each laid out in its own
/// frame. Vertical text is laid out in a frame that lies on its side, and then
/// put in the box (`wml::turned`). A text path is fitted to the box ([`fit_text_path`]). A shape that
/// holds nothing (`raw` `None`) lays out nothing.
///
/// Declared:
/// - Its lists are counted afresh in each story (`wml::story::layout_story`).
/// - `bodyPr wrap="none"` is not read: the text wraps at the box's width.
/// - A picture or text box anchored in the box's own paragraphs is not
///   drawn. One floating in a table cell of the box is drawn, at the cell
///   (`TableCache::place_row`).
/// - Nested boxes, which the spec makes non-conformant, are drawn one level
///   deep; a box past [`TEXT_BOX_DEPTH_LIMIT`] is left empty. A group is no
///   level of its own: its boxes count as boxes outside a group do.
pub(crate) fn layout_text_box(
    raw: Option<&BoxContent>,
    width_px: f64,
    height_px: f64,
    frame: &TextBoxFrame,
    font_cache: &FontCache,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<PlacedStory, JsValue> {
    let ins = frame.insets;
    let (laid_width, laid_height) = frame.flow.frame_size((width_px, height_px));
    let lay = |raw: &CTTxbxContent, width_px, insets| box_story(
        raw, frame.flow, width_px, insets, font_cache, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels,
    );
    let part = match raw {
        Some(BoxContent::Story(raw)) => lay(raw, laid_width, ins)?.map(|story| Part {
            placed: position_story(&story, 0.0, laid_width, ins.left, ins.right, None),
            height: story.total_height,
        }),
        Some(BoxContent::Linked(link)) => link.part(font_cache, &lay)?,
        Some(BoxContent::Group(members)) => {
            let place = |m: &GroupMember| match m {
                GroupMember::Picture(ai) => Ok(PlacedDrawing::Image(ai.clone())),
                GroupMember::Shape { at: (x, y, width_px, height_px), frame, content } => {
                    let PlacedStory { lines, rows, floats } = layout_text_box(
                        content.as_ref(), *width_px, *height_px, frame, font_cache, style_ctx, default_ppr,
                        default_tab_stop_px, theme_fonts, numbering_levels,
                    )?;
                    Ok(PlacedDrawing::TextBox(PositionedTextBox {
                        lines, rows, floats, x: *x, y: *y, width_px: *width_px, height_px: *height_px,
                        behind_text: false, frame: (**frame).clone(),
                    }))
                }
            };
            let members = members.iter().map(place).collect::<Result<_, JsValue>>()?;
            return Ok(PlacedStory { floats: StoryFloats { members, ..StoryFloats::default() }, ..PlacedStory::default() });
        }
        Some(BoxContent::TextPath { path, color, opacity }) => {
            let text_path = Some(Box::new(fit_text_path(path, color, *opacity, height_px, font_cache)));
            return Ok(PlacedStory { floats: StoryFloats { text_path, ..StoryFloats::default() }, ..PlacedStory::default() });
        }
        None => None,
    };
    let Some(Part { placed, height }) = part else { return Ok(PlacedStory::default()) };
    let PlacedStory { mut lines, mut rows, mut floats } = placed;
    let room = laid_height - ins.top - ins.bottom;
    let shift = ins.top + match frame.anchor {
        TextBoxAnchor::Top => 0.0,
        TextBoxAnchor::Center => ((room - height) / 2.0).max(-frame.text_room().top),
        TextBoxAnchor::Bottom => room - height,
    };
    for line in &mut lines {
        line.baseline_y += shift;
    }
    for row in &mut rows {
        row.shift_down(shift);
    }
    for ai in &mut floats.images {
        ai.y += shift;
    }
    for tb in &mut floats.text_boxes {
        tb.y += shift;
    }
    // Text that set no colour of its own takes the shape style's.
    if let Some(color) = &frame.text_color {
        let mut last = None;
        let cell_lines = rows.iter_mut().flat_map(|r| r.cells.iter_mut()).flat_map(|c| c.lines.iter_mut());
        for item in lines.iter_mut().chain(cell_lines).flat_map(|l| l.segments.iter_mut()).flat_map(|s| s.items.iter_mut()) {
            if item.style.auto_color {
                change_style(&mut item.style, &mut last, |style| {
                    style.color = color.clone();
                    style.auto_color = false;
                });
            }
        }
    }
    Ok(frame.flow.stand(PlacedStory { lines, rows, floats }, (width_px, height_px)))
}

/// A text path (Part 4 §19.1.2.23) laid out in a box `height_px` tall, drawn
/// in `color` at `opacity`: in its font, bold and italic as it names them,
/// through the substitute every other text gets, the default when it names
/// none; its em sized so its capitals fill the box's height; and the width
/// it has in that face, for the paint to stretch it to the box's width
/// ([`paint_text_path`]).
///
/// Declared, not measured in Word: capitals are taken as 0.72 em whatever
/// the face's own are, with no room for ascenders and descenders, which the
/// box holds too where the path does not `trim` it; and a path that names no
/// font is drawn in the one a run is.
fn fit_text_path(path: &VmlTextPath, color: &str, opacity: f64, height_px: f64, font_cache: &FontCache) -> FittedTextPath {
    let family = path.font_family.as_deref().unwrap_or(DEFAULT_FONT_FAMILY);
    let mut style = Rc::new(RunStyle {
        bold: path.bold,
        italic: path.italic,
        font_pt: (height_px / 0.72).max(1.0) * 72.0 / 96.0,
        family: resolve_font_with_fallbacks(family, font_cache),
        color: color.to_owned(),
        // As `fill_text` draws on a page.
        glyph_features: GlyphFeatures::new(Kerning::Off, true),
        ..RunStyle::default()
    });
    let (_, _, shaped) = measure_item_text(&path.text, &mut style, font_cache, &FaceCache::new());
    FittedTextPath { text: path.text.clone(), style, opacity, natural_width: shaped.map(|run| run.total_advance) }
}

/// Paint the text path `path` on its box's `frame`, the caller having
/// turned the canvas as the box turns: centred on the frame, and stretched
/// across its width from the width the text has in its face. Text the face
/// has no glyphs for draws in a font of the browser's, which alone knows its
/// width, and is measured here; a recorded page has no browser to ask (0.0),
/// and that text stays as wide as it is.
fn paint_text_path(p: &dyn Painter, path: &FittedTextPath, frame: Xywh) -> Result<(), JsValue> {
    let (x, y, w, h) = frame;
    p.save();
    p.set_global_alpha(path.opacity);
    p.set_fill_style_str(&path.style.color);
    p.translate(x + w / 2.0, y + h / 2.0)?;
    p.set_text_align("center");
    p.set_text_baseline("middle");
    p.set_font(&path.style.font_css());
    let natural = path.natural_width.unwrap_or_else(|| p.measure_text_width(&path.text));
    if natural > 1.0 {
        p.scale(w / natural, 1.0)?;
    }
    p.fill_text(&path.text, 0.0, 0.0)?;
    p.restore();
    Ok(())
}

/// Paint a text box, or a Word shape, group or canvas drawn as one: its fill, its
/// content clipped to the box, then its outline and line ends, the fill and
/// outline on the box's silhouette by the shared shape paint
/// ([`ShapePaint`](crate::engine::shape::ShapePaint), which casts the box's
/// shadow once). The content is its lines and table rows, with the floats
/// its cells hold behind or in front of them by `behindDoc` (§20.4.2.3); a
/// shape with no story has none, and nothing is clipped. The fill and
/// outline turn with the box, the clipped content with its text
/// ([`TextBoxFrame::text_transform`](crate::wml::drawing::TextBoxFrame)),
/// each about the frame's centre. The members of a group or a canvas paint in
/// order in place of a story, each turned where it stands, and its box clips
/// none of them. A group has no fill or outline of its own; a canvas's are its
/// background, under its members, and its border, over them. A text path
/// paints in place of a story too, turned with its box and not clipped to it.
///
/// Deviation, declared: the outline is drawn over the text, where DrawingML
/// draws a shape's text over the shape. It keeps the edge crisp over text
/// that reaches it, and the legacy (VML) boxes' paint unchanged.
pub(crate) fn render_text_box(
    p: &dyn Painter,
    tb: &PositionedTextBox,
    bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    ul_trail_space: bool,
) -> Result<(), JsValue> {
    let frame = (tb.x, tb.y, tb.width_px, tb.height_px);
    p.save();

    let painted = tb.frame.transform.paint(p, frame, || Ok(tb.frame.paint.paint_fill(p, frame)))?;

    let has_content = !(tb.lines.is_empty() && tb.rows.is_empty() && tb.floats.images.is_empty() && tb.floats.text_boxes.is_empty());
    if has_content {
        tb.frame.text_transform.paint(p, frame, || {
            // Clip content to box bounds, but for the sides of a table that
            // hangs over them, which Word shows.
            let (left, right) = tb.rows.iter().flat_map(|row| &row.cells).fold((0.0, tb.width_px), |(left, right), cell| {
                let reach = |edge: &Option<crate::engine::border::Edge>| edge.as_ref().map_or(0.0, |e| e.band_width() / 2.0);
                (f64::min(left, cell.x - reach(&cell.border_left)), f64::max(right, cell.x + cell.width_px + reach(&cell.border_right)))
            });
            p.save();
            p.begin_path();
            p.rect(tb.x + left, tb.y, right - left, tb.height_px);
            p.clip();

            // Content, its lines then its tables, as a header paints its band,
            // between the floats behind them and those in front.
            paint_box_floats(p, tb, true, bitmaps, charts, ul_trail_space)?;
            for line in &tb.lines {
                render_line(p, &line.offset(tb.x, tb.y), bitmaps, charts, ul_trail_space)?;
            }
            for row in &tb.rows {
                render_table_row(p, &row.offset(tb.x, tb.y), bitmaps, charts, ul_trail_space)?;
            }
            paint_box_floats(p, tb, false, bitmaps, charts, ul_trail_space)?;
            p.restore(); // remove clip
            Ok(())
        })?;
    }

    for member in &tb.floats.members {
        match member {
            PlacedDrawing::Image(ai) => paint_held_picture(p, tb, ai, charts)?,
            PlacedDrawing::TextBox(inner) => paint_held_box(p, tb, inner, bitmaps, charts, ul_trail_space)?,
        }
    }
    if let Some(path) = &tb.floats.text_path {
        tb.frame.text_transform.paint(p, frame, || paint_text_path(p, path, frame))?;
    }

    // The outline, outside the clip so it's crisp on the edge.
    tb.frame.transform.paint(p, frame, || {
        tb.frame.paint.paint_outline(p, frame, painted);
        Ok(())
    })?;

    p.restore();
    Ok(())
}

/// Paint the floats a text box's table cells hold that sit `behind` its
/// text, or those in front of it, moved onto the page with the box.
fn paint_box_floats(
    p: &dyn Painter,
    tb: &PositionedTextBox,
    behind: bool,
    bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    ul_trail_space: bool,
) -> Result<(), JsValue> {
    for ai in tb.floats.images.iter().filter(|ai| ai.behind_text == behind) {
        paint_held_picture(p, tb, ai, charts)?;
    }
    for inner in tb.floats.text_boxes.iter().filter(|inner| inner.behind_text == behind) {
        paint_held_box(p, tb, inner, bitmaps, charts, ul_trail_space)?;
    }
    Ok(())
}

/// Paint a picture `tb` holds, box-local, moved onto the page with the box.
fn paint_held_picture(p: &dyn Painter, tb: &PositionedTextBox, ai: &AnchoredImageLayout, charts: &ChartPaint) -> Result<(), JsValue> {
    let (x, y, w, h) = ai.frame();
    paint_picture(p, &ai.rel_id, (tb.x + x, tb.y + y, w, h), ai.style.as_deref(), charts)
}

/// Paint a text box `tb` holds, box-local, moved onto the page with the box.
fn paint_held_box(
    p: &dyn Painter,
    tb: &PositionedTextBox,
    inner: &PositionedTextBox,
    bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    ul_trail_space: bool,
) -> Result<(), JsValue> {
    let moved = PositionedTextBox { x: tb.x + inner.x, y: tb.y + inner.y, ..inner.clone() };
    render_text_box(p, &moved, bitmaps, charts, ul_trail_space)
}

/// Fill the cells of a positioned table row (§17.4.32 shd).
fn fill_cells(p: &dyn Painter, row: &PagedTableRow) {
    for cell in &row.cells {
        if cell.v_merged_away { continue; }
        if let Some(fill) = &cell.fill_color {
            p.set_fill_style_str(fill);
            p.fill_rect(cell.x, row.y_top, cell.width_px, cell.height_px);
        }
    }
}

/// Stroke the borders and diagonals of a positioned table row's cells. A
/// merged cell's borders are stroked row by row, its diagonals across its box.
fn stroke_cells(p: &dyn Painter, row: &PagedTableRow) {
    for cell in &row.cells {
        // Cell borders stroke corner-to-corner (no device-pixel snap), in the
        // order top, bottom, left, right, each in its line style.
        let (x0, y0) = (cell.x, row.y_top);
        let (x1, y1) = (cell.x + cell.width_px, row.y_top + row.height_px);
        for (side, edge, a, b) in [
            (EdgeSide::Top, &cell.border_top, (x0, y0), (x1, y0)),
            (EdgeSide::Bottom, &cell.border_bottom, (x0, y1), (x1, y1)),
            (EdgeSide::Left, &cell.border_left, (x0, y0), (x0, y1)),
            (EdgeSide::Right, &cell.border_right, (x1, y0), (x1, y1)),
        ] {
            if let Some(e) = edge {
                stroke_styled(p, e, side, a, b);
            }
        }
        // Diagonals run corner to corner.
        if let Some(d) = cell.diagonals.as_ref().filter(|_| !cell.v_merged_away) {
            let y1 = row.y_top + cell.height_px;
            if let Some(e) = &d.down {
                stroke_styled(p, e, EdgeSide::Top, (x0, y0), (x1, y1));
            }
            if let Some(e) = &d.up {
                stroke_styled(p, e, EdgeSide::Top, (x1, y0), (x0, y1));
            }
        }
    }
}

/// Paint with the canvas clipped to `cell` of `row`, grown by `room` on every
/// side.
fn in_cell<T>(p: &dyn Painter, row: &PagedTableRow, cell: &PagedTableCell, room: f64, paint: impl FnOnce() -> T) -> T {
    p.save();
    p.begin_path();
    p.rect(cell.x - room, row.y_top - room, cell.width_px + 2.0 * room, cell.height_px + 2.0 * room);
    p.clip();
    let out = paint();
    p.restore();
    out
}

/// Half the width of the widest border of the tables nested in `cell`: what
/// one on the cell's own edge draws outside it.
fn nested_border_reach(cell: &PagedTableCell) -> f64 {
    cell.nested.iter().flat_map(|r| &r.cells)
        .flat_map(|c| [&c.border_top, &c.border_bottom, &c.border_left, &c.border_right])
        .flatten()
        .map(|e| e.band_width() / 2.0)
        .fold(0.0, f64::max)
}

/// Paint one positioned table row (§17.4): every fill, then every border, then
/// the text, each clipped to its cell. Within a step the tables nested in a
/// cell follow the row itself, so the fill of one that starts at the cell's
/// edge does not cover the cell's border. Shared by the body content loop and
/// the header/footer band (§17.10 header/footer tables).
///
/// Declared: a nested table is cut where the cell that holds it ends, its
/// text and its borders alike, whatever its own width or its rows' heights
/// ask for; a cell of it does not clip its own text.
pub(crate) fn render_table_row(
    p: &dyn Painter,
    row: &PagedTableRow,
    bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    ul_trail_space: bool,
) -> Result<(), JsValue> {
    let hosts = || row.cells.iter().filter(|c| !c.nested.is_empty());
    fill_cells(p, row);
    for cell in hosts() {
        in_cell(p, row, cell, 0.0, || cell.nested.iter().for_each(|r| fill_cells(p, r)));
    }
    stroke_cells(p, row);
    for cell in hosts() {
        in_cell(p, row, cell, nested_border_reach(cell), || cell.nested.iter().for_each(|r| stroke_cells(p, r)));
    }
    p.set_text_baseline("alphabetic");
    for cell in &row.cells {
        in_cell(p, row, cell, 0.0, || {
            cell.lines.iter().try_for_each(|line| render_line(p, line, bitmaps, charts, ul_trail_space))
        })?;
    }
    Ok(())
}

/// Draw a line of a table cell, a text box, a header or a footer, on its
/// paragraph's shading and turned as it stands on the page (`wml::turned`).
pub(crate) fn render_line(
    p: &dyn Painter,
    line: &PagedLine,
    bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    ul_trail_space: bool,
) -> Result<(), JsValue> {
    line.paint_turned(p, || {
        shade_line(p, line);
        draw_line(p, line, bitmaps, charts, ul_trail_space)
    })
}

/// Fill a line with its paragraph's shading (§17.3.1.31).
pub(crate) fn shade_line(p: &dyn Painter, line: &PagedLine) {
    if let Some(ref shading) = line.para_shading {
        p.set_fill_style_str(shading);
        p.fill_rect(line.content_left, line.top(), line.content_right - line.content_left, line.line_height);
    }
}

/// Draw a line on its paragraph's shading ([`shade_line`]).
pub(crate) fn draw_line(
    p: &dyn Painter,
    line: &PagedLine,
    bitmaps: &HashMap<String, ImageBitmap>,
    charts: &ChartPaint,
    ul_trail_space: bool,
) -> Result<(), JsValue> {
    let bdr_top = line.top();

    {
        let (left, right) = (line.content_left, line.content_right);
        if line.is_first_line {
            if let Some(ref b) = line.border_top {
                let y = bdr_top - b.space_px;
                stroke_styled(p, &b.line, EdgeSide::Top, (left, y), (right, y));
            }
        }
        if line.is_last_line {
            if let Some(ref b) = line.border_bottom {
                let y = bdr_top + line.line_height + b.space_px;
                stroke_styled(p, &b.line, EdgeSide::Bottom, (left, y), (right, y));
            }
        }
        // A paragraph continuing the box above reaches its sides up across
        // the gap from its first line.
        let reach = |b: &crate::wml::border::BorderEdge| if line.is_first_line { b.reach_up } else { 0.0 };
        if let Some(ref b) = line.border_left {
            let x = left - b.space_px;
            stroke_styled(p, &b.line, EdgeSide::Left, (x, bdr_top - reach(b)), (x, bdr_top + line.line_height));
        }
        if let Some(ref b) = line.border_right {
            let x = right + b.space_px;
            stroke_styled(p, &b.line, EdgeSide::Right, (x, bdr_top - reach(b)), (x, bdr_top + line.line_height));
        }
    }

    // §17.18.84 bar tab: a vertical rule at the stop position, spanning the
    // line box of every line of the paragraph. Purely decorative — never a
    // text-advance stop (excluded from `ResolvedTabStops::custom`). Auto/black
    // hairline, same vertical extent idiom as the paragraph side borders.
    for &x in &line.bar_tabs {
        p.set_stroke_style_str(DEFAULT_TEXT_COLOR);
        p.set_line_width(1.0);
        p.begin_path(); p.move_to(x, bdr_top); p.line_to(x, bdr_top + line.line_height); p.stroke();
    }

    // The item the line's text ends with, which a right-to-left line draws at
    // its left.
    let line_final = line
        .segments
        .last()
        .and_then(|seg| seg.items.iter().max_by_key(|it| it.line_order));

    for seg in &line.segments {
      // §17.3.2.4 run borders: one box round each stretch of neighbouring
      // items with the same border, from a little above the text to a little
      // below, `space` out on every side. Declared: the box takes no room in
      // the line, and Word's border box metrics are approximated from the
      // font size.
      {
          let mut x = seg.x_start;
          let mut i = 0;
          while i < seg.items.len() {
              let Some(b) = seg.items[i].style.border.clone() else {
                  x += seg.items[i].width;
                  i += 1;
                  continue;
              };
              let start = x;
              let mut font_px: f64 = 0.0;
              while i < seg.items.len() && seg.items[i].style.border.as_deref() == Some(&*b) {
                  font_px = font_px.max(pt_to_px(seg.items[i].style.font_pt));
                  x += seg.items[i].width;
                  i += 1;
              }
              let (x0, x1) = (start - b.space_px, x + b.space_px);
              let (y0, y1) = (line.baseline_y - font_px * 0.85 - b.space_px, line.baseline_y + font_px * 0.25 + b.space_px);
              for (side, a, c) in [
                  (EdgeSide::Top, (x0, y0), (x1, y0)),
                  (EdgeSide::Bottom, (x0, y1), (x1, y1)),
                  (EdgeSide::Left, (x0, y0), (x0, y1)),
                  (EdgeSide::Right, (x1, y0), (x1, y1)),
              ] {
                  stroke_styled(p, &b.line, side, a, c);
              }
          }
      }
      let mut x = seg.x_start;
      for item in &seg.items {
        if let Some(m) = &item.math {
            // OMML math atom: paint the flattened box at the item's
            // origin on the text baseline; the atom's own ascent/descent already
            // grew the line box (LayoutLine::push).
            crate::wml::math::render_math_box(p, m, x, line.baseline_y, &item.style.color)?;
            x += item.width;
            continue;
        }
        if let Some(mark) = item.drawn_mark {
            match mark {
                DrawnMark::CheckBox { checked } => paint_check_box(p, checked, x, line.baseline_y, &item.style),
                DrawnMark::NoteRule { .. } => paint_note_rule(p, x, item.width, line.baseline_y, &item.style),
            }
            x += item.width;
            continue;
        }
        let frame = item.drawn_at(x, line.baseline_y).map(|(frame, _)| frame);
        if let (Some(tb), Some((box_x, box_y, width_px, height_px))) = (&item.text_box, frame) {
            let ptb = PositionedTextBox {
                lines: tb.lines.clone(),
                rows: tb.rows.clone(),
                floats: tb.floats.clone(),
                x: box_x,
                y: box_y,
                width_px,
                height_px,
                behind_text: false,
                frame: tb.frame.clone(),
            };
            let paint = || render_text_box(p, &ptb, bitmaps, charts, ul_trail_space);
            if item.is_rule() { paint()? } else { line.turn.undone().paint(p, (box_x, box_y, width_px, height_px), paint)? }
            x += item.width;
            continue;
        }
        if let (Some(img), Some(frame)) = (&item.image, frame) {
            line.turn.undone().paint(p, frame, || paint_picture(p, &img.rel_id, frame, img.style.as_deref(), charts))?;
        } else {
            // The canvas puts a string's trailing spaces on its own base side,
            // the right (UAX #9 L1), isolate or not. So a word that has them on
            // its left is drawn without them.
            let full = item.drawn_text();
            let text = if item.spaces_on_left() { full.trim_end() } else { full.as_str() };
            let text_x = text_left(item, x);
            let bg = item.style.highlight.as_ref().or(item.style.run_shading.as_ref());
            if let Some(bg_color) = bg {
                p.set_fill_style_str(bg_color);
                let font_px = pt_to_px(item.style.font_pt);
                let hl_top = line.baseline_y - font_px * 0.85;
                let hl_height = font_px * 1.15;
                // An item whose content is its whole width, an undecorated
                // number's slot included, is highlighted from its left.
                let hl_x = if item.content_width < item.width { text_x } else { x };
                p.fill_rect(hl_x, hl_top, item.content_width, hl_height);
            }

            p.set_font(&item.style.font_css());
            p.set_fill_style_str(&item.style.color);

            let rise = pt_to_px(item.style.font_pt) * item.style.vert_align.rise();
            let text_y = line.baseline_y - rise - item.style.baseline_shift_px;

            let (run, order) = (item.shaped.as_ref(), TextOrder::of(item));
            let turns_back = line.turn.turns_letters_back && text.contains(|c| Upright::EastAsian.has(c));
            let paint = || if turns_back {
                paint_letters_turned_back(p, item, text, (text_x, text_y))
            } else {
                paint_run_text(p, &item.style, run, text, order, text_x, text_y)
            };
            let join = item.join.as_ref();
            match join.and_then(|join| join.stretch(item.content_width)) {
                Some(by) => {
                    p.save();
                    p.translate(text_x * (1.0 - by), 0.0)?;
                    p.scale(by, 1.0)?;
                    paint()?;
                    p.restore();
                }
                None => paint()?,
            }
        }
        let is_line_final = line_final.is_some_and(|last| std::ptr::eq(last, item));
        // The left edge and width of the item, and of its text alone.
        let (whole, letters) = ((x, item.width), (text_left(item, x), item.content_width));
        let (deco_x, deco_w) = if rules_text_only(item, is_line_final, ul_trail_space) { letters } else { whole };

        // Underline. Tabs are underlined too (fill-in blanks are underlined
        // tabs), over their whole width; "words" skips the spaces.
        let ul = item.style.underline;
        if ul != Underline::None && item.image.is_none() && !(ul == Underline::Words && item.tab.is_some()) {
            let (left, width) = if item.tab.is_some() {
                whole
            } else if ul == Underline::Words {
                letters
            } else {
                (deco_x, deco_w)
            };
            let colour = item.style.underline_color.as_deref().unwrap_or(&item.style.color);
            let font_px = pt_to_px(item.style.font_pt);
            paint_underline(p, ul, colour, left, line.baseline_y + font_px * UNDERLINE_DROP, width);
        }

        // Draw strikethrough
        if (item.style.strikethrough || item.style.double_strike) && item.image.is_none() && item.tab.is_none() {
            p.set_stroke_style_str(&item.style.color);
            let font_px = pt_to_px(item.style.font_pt);
            let strike_y = line.baseline_y - font_px * STRIKE_RISE;
            p.set_line_width(1.0);
            p.begin_path();
            p.move_to(deco_x, strike_y);
            p.line_to(deco_x + deco_w, strike_y);
            p.stroke();
            if item.style.double_strike {
                let y2 = strike_y + SECOND_LINE_PX;
                p.begin_path();
                p.move_to(deco_x, y2);
                p.line_to(deco_x + deco_w, y2);
                p.stroke();
            }
        }

        if let Some(ref tab) = item.tab {
            if tab.leader != TabLeader::None && item.width > 0.0 {
                let leader_ch = match tab.leader {
                    TabLeader::Dot => ".",
                    TabLeader::Hyphen => "-",
                    TabLeader::Underscore => "_",
                    TabLeader::MiddleDot => "\u{00B7}",
                    TabLeader::Heavy => "\u{2500}",
                    TabLeader::None => "",
                };
                if !leader_ch.is_empty() {
                    p.set_font(&item.style.font_css());
                    p.set_fill_style_str(&item.style.color);
                    let count = tab_leader_count(item.width, item.style.font_pt);
                    if count > 0 {
                        let leader_str: String = leader_ch.repeat(count);
                        p.fill_text(&leader_str, x, line.baseline_y)?;
                    }
                }
            }
        }
        x += item.width;
      }
    }
    Ok(())
}

/// Draw a check box (§17.16.7) whose item starts at `x` on a line whose
/// baseline is at `baseline_y`: a square in the text's colour, crossed
/// corner to corner when `checked`, through the shared shape outline.
///
/// Declared, not measured in Word: the look. The square is 0.8 of the em of
/// its item's size on a side, centred in the item and standing on the
/// baseline, its line a sixteenth of that em. The shading Word gives form
/// fields on screen is not drawn.
fn paint_check_box(p: &dyn Painter, checked: bool, x: f64, baseline_y: f64, style: &RunStyle) {
    use crate::engine::geom::PathCmd::{Close, LineTo, MoveTo};
    use crate::engine::shape::{ShapeOutline, ShapePaint};
    let em = pt_to_px(style.font_pt);
    let side = em * 0.8;
    let mut path = vec![
        MoveTo { x: 0.0, y: 0.0 },
        LineTo { x: side, y: 0.0 },
        LineTo { x: side, y: side },
        LineTo { x: 0.0, y: side },
        Close,
    ];
    if checked {
        path.extend([
            MoveTo { x: 0.0, y: 0.0 },
            LineTo { x: side, y: side },
            MoveTo { x: side, y: 0.0 },
            LineTo { x: 0.0, y: side },
        ]);
    }
    let paint = ShapePaint {
        geometry: Some(vec![path.into()]),
        outline: Some(ShapeOutline { color: style.color.clone(), width_px: em / 16.0, ..Default::default() }),
        ..Default::default()
    };
    paint.paint_outline(p, (x + (em - side) / 2.0, baseline_y - side, side, side), Painted::Nothing);
}

/// Draw the rule of a separator note (§17.11.23, §17.11.1) from `x`, `width`
/// long, on a line whose baseline is at `baseline_y`, in the text's colour.
///
/// Declared, not measured in Word: it is half a pixel thick, and as high over
/// the baseline as a line that strikes the text out.
fn paint_note_rule(p: &dyn Painter, x: f64, width: f64, baseline_y: f64, style: &RunStyle) {
    let y = baseline_y - pt_to_px(style.font_pt) * STRIKE_RISE;
    p.set_stroke_style_str(&style.color);
    p.set_line_width(0.5);
    p.begin_path();
    p.move_to(x, y);
    p.line_to(x + width, y);
    p.stroke();
}

/// The order the canvas is to set a string's characters in. The canvas lays
/// out every string left to right, so a right-to-left item handed over as it
/// is gets its edge neutrals on the wrong side: "שלום." with the period right
/// of the word. The marks that give it another order have no advance, so the
/// measured width still holds.
#[derive(Clone, Copy)]
pub(crate) enum TextOrder {
    /// As the canvas sets them, left to right.
    Ltr,
    /// In the item's own direction, an odd embedding level: inside RLI…PDI
    /// (U+2067, U+2069, UAX #9 X5a).
    Rtl,
    /// In one direction whatever the characters' classes, as an override
    /// (§17.3.2.3) sets them: inside RLO or LRO…PDF (X4, X5).
    Forced { rtl: bool },
}

impl TextOrder {
    pub(crate) fn of(item: &Item) -> Self {
        match (item.explicit.overrides(), item.rtl) {
            (true, rtl) => Self::Forced { rtl },
            (false, true) => Self::Rtl,
            (false, false) => Self::Ltr,
        }
    }
}

/// Draw a run's `text` from `x` in `order`, as body text and math both do. A
/// shaped run that is not one glyph per character (ligatures, marks,
/// offsets) is drawn cluster by cluster, each cluster at its shaped position.
/// Any other run is drawn whole, and so is a right-to-left one: drawn a
/// cluster at a time, Arabic letters could not join.
pub(crate) fn paint_run_text(
    p: &dyn Painter,
    style: &RunStyle,
    shaped: Option<&ShapedRun>,
    text: &str,
    order: TextOrder,
    x: f64,
    y: f64,
) -> Result<(), JsValue> {
    let draw = |t: &str, x: f64, y: f64| match order {
        TextOrder::Ltr => p.paint_glyph_run(style, t, x, y),
        TextOrder::Rtl => p.paint_glyph_run(style, &format!("\u{2067}{t}\u{2069}"), x, y),
        TextOrder::Forced { rtl } => {
            let code = if rtl { '\u{202E}' } else { '\u{202D}' };
            p.paint_glyph_run(style, &format!("{code}{t}\u{202C}"), x, y)
        }
    };
    let Some(shaped) = shaped.filter(|s| !s.is_simple && !s.rtl) else {
        return if text.is_empty() { Ok(()) } else { draw(text, x, y) };
    };
    let mut gx = x;
    for (glyphs, bytes) in shaped.clusters() {
        let text: String = shaped.text.get(bytes).unwrap_or_default()
            .chars()
            .filter(|c| !is_layout_control(*c))
            .collect();
        if !text.is_empty() {
            draw(&text, gx + glyphs[0].x_offset, y - glyphs[0].y_offset)?;
        }
        gx += glyphs.iter().map(|g| g.x_advance).sum::<f64>();
    }
    Ok(())
}

/// Draw the `text` of `item`, whose East Asian letters turn back by a quarter
/// about their middle, on the baseline from `(x, y)` on: they stand upright in a
/// line that goes down.
///
/// Declared, not measured in Word: the middle of such a letter is 0.38 of its size
/// over the baseline, the middle of the square that it fills in most fonts.
fn paint_letters_turned_back(p: &dyn Painter, item: &Item, text: &str, (x, y): (f64, f64)) -> Result<(), JsValue> {
    let em = pt_to_px(item.style.font_pt);
    let own = |c: char| Upright::EastAsian.has(c);
    // What does not turn back is drawn in one piece.
    let letters = letters(text);
    let is_own = |letter: &std::ops::Range<usize>| text[letter.clone()].starts_with(own);
    for piece in letters.chunk_by(|a, b| !is_own(a) && !is_own(b)) {
        let bytes = piece[0].start..piece[piece.len() - 1].end;
        let [from, to] = [bytes.start, bytes.end].map(|byte| byte_to_x_local(item, byte));
        let shown = &text[bytes];
        let Some(first) = shown.chars().next().filter(|c| own(*c)) else {
            p.paint_glyph_run(&item.style, shown, x + from, y)?;
            continue;
        };
        let (aside, middle) = (em * Upright::aside(first), (x + (from + to) / 2.0, y - em * 0.38, 0.0, 0.0));
        Transform::of(Some(-5_400_000), false, false)
            .paint(p, middle, || p.paint_glyph_run(&item.style, shown, x + from + aside, y - aside))?;
    }
    Ok(())
}

/// Draw an underline of style `ul` from `x` to `x + width` at `y`
/// (§17.18.99). Dotted and dashed styles are dash patterns in units of the
/// line width; wavy ones are a run of half-wave curves near the page
/// ([`wave_span`]).
///
/// Declared: the thickness is the same for each font size, and not the font's
/// own underline metrics.
fn paint_underline(p: &dyn Painter, ul: Underline, colour: &str, x: f64, y: f64, width: f64) {
    use Underline as U;
    if width <= 0.0 {
        return;
    }
    let heavy = matches!(ul, U::DottedHeavy | U::DashedHeavy | U::DashLongHeavy | U::DashDotHeavy | U::DashDotDotHeavy | U::WavyHeavy);
    let t = match ul {
        U::Thick => 1.5,
        U::Double => 0.7,
        _ if heavy => 2.0,
        _ => 1.0,
    };
    p.set_stroke_style_str(colour);
    p.set_line_width(t);
    let straight = |y: f64| {
        p.begin_path();
        p.move_to(x, y);
        p.line_to(x + width, y);
        p.stroke();
    };
    let wave = |y: f64| {
        let half = 2.0 * t + 1.0;
        let amp = t + 0.5;
        let ((x, _), width) = wave_span((x, y), (1.0, 0.0), width, half);
        p.begin_path();
        p.move_to(x, y);
        let mut cx = x;
        let mut up = true;
        while cx < x + width {
            let next = (cx + half).min(x + width);
            p.quadratic_curve_to((cx + next) / 2.0, if up { y - amp } else { y + amp }, next, y);
            cx = next;
            up = !up;
        }
        p.stroke();
    };
    let dash: &[f64] = match ul {
        U::Dotted | U::DottedHeavy => &[1.0, 2.0],
        U::Dash | U::DashedHeavy => &[4.0, 3.0],
        U::DashLong | U::DashLongHeavy => &[8.0, 4.0],
        U::DotDash | U::DashDotHeavy => &[4.0, 2.0, 1.0, 2.0],
        U::DotDotDash | U::DashDotDotHeavy => &[4.0, 2.0, 1.0, 2.0, 1.0, 2.0],
        _ => &[],
    };
    match ul {
        U::Wave | U::WavyHeavy => wave(y),
        U::WavyDouble => {
            wave(y);
            wave(y + 2.5);
        }
        U::Double => {
            straight(y);
            straight(y + SECOND_LINE_PX);
        }
        _ if !dash.is_empty() => {
            let segments: Vec<f64> = dash.iter().map(|d| d * t).collect();
            p.set_line_dash(&segments);
            straight(y);
            p.clear_line_dash();
        }
        _ => straight(y),
    }
}

/// Where the text of an item whose left edge is at `x` starts, which is where
/// what marks the text alone starts: after the spaces on its left
/// ([`Item::spaces_on_left`]), or where a list number's does in its slot
/// (`Item::list_number`), which leaves the space of its suffix out.
fn text_left(item: &Item, x: f64) -> f64 {
    match item.list_number {
        Some(inset) => x + inset,
        None if item.spaces_on_left() && item.visible_text().ends_with(char::is_whitespace) => {
            x + item.width - item.content_width
        }
        None => x,
    }
}

/// Whether an item's underline and strike cover its text alone, not the space
/// after it. The item that ends its line does, so the rule never runs under
/// end-of-line trailing whitespace (Word behavior; `ul_trail_space`
/// §17.15.3.8 restores full width). Synthesized zero-length-span items
/// (numbering markers — §17.9.24: the level rPr formats the lvlText only,
/// never the suff gap or the hanging-slot pad) do so MID-line too. Every other
/// sentinel item construction sets `content_width == width`, so the sentinel
/// arm only diverges for a decorated marker.
pub(crate) fn rules_text_only(item: &Item, is_line_final: bool, ul_trail_space: bool) -> bool {
    (is_line_final && !ul_trail_space)
        || (item.char_start == CHAR_START_SENTINEL && item.char_len == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::effect::OuterShadow;
    use crate::RunStyle;

    /// Minimal text item: `width` 30 with `content_width` 24 (as if the last
    /// 6px were trailing whitespace / the marker's suffix gap + slot pad).
    fn item(char_start: u32, char_len: u32) -> Item {
        Item {
            text: "1.".into(),
            style: RunStyle::marker(),
            width: 30.0,
            content_width: 24.0,
            char_start,
            char_len,
            ..Default::default()
        }
    }

    /// A turned picture that is no chart turns the page once.
    #[test]
    fn a_turned_picture_turns_the_page_once() {
        use crate::engine::displaylist::{DrawCmd, RecordingPainter};
        let transform = Transform { rot: 30.0, ..Default::default() };
        let rec = RecordingPainter::new();
        let style = PictureStyle { transform, ..Default::default() };
        paint_picture(&rec, "rId5", (10.0, 20.0, 80.0, 40.0), Some(&style), &Default::default()).expect("the picture paints");
        let cmds = rec.take();
        assert_eq!(cmds.iter().filter(|cmd| matches!(cmd, DrawCmd::Rotate { .. })).count(), 1, "{cmds:?}");
        assert!(cmds.iter().any(|cmd| matches!(cmd, DrawCmd::DrawImage { .. })), "{cmds:?}");
    }

    /// The §17.9.24 decorated-marker branch: a sentinel (marker) item is ruled
    /// over its text even MID-line, so a level-rPr underline never
    /// runs across the suff gap or the hanging-slot pad. This is the branch
    /// the layout-level assertions cannot reach (native tests do not paint).
    #[test]
    fn a_decorated_marker_is_ruled_over_its_text_only() {
        let marker = item(CHAR_START_SENTINEL, 0);
        for (is_line_final, ul_trail_space) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            assert!(rules_text_only(&marker, is_line_final, ul_trail_space));
        }
    }

    /// Regular text items are ruled whole mid-line (a continuous underline
    /// across inter-word spaces), over their text when line-final (no rule
    /// under trailing whitespace) unless §17.15.3.8 `ulTrailSpace` restores
    /// it.
    #[test]
    fn text_is_ruled_over_its_space_but_at_the_lines_end() {
        let text = item(0, 2);
        assert!(!rules_text_only(&text, false, false));
        assert!(rules_text_only(&text, true, false));
        assert!(!rules_text_only(&text, true, true));
    }

    /// A sentinel with a nonzero span (defensive: no such item exists today)
    /// is NOT treated as a marker — both sentinel conditions must hold.
    #[test]
    fn a_sentinel_with_a_span_is_ruled_whole() {
        let odd = item(CHAR_START_SENTINEL, 2);
        assert!(!rules_text_only(&odd, false, false));
    }

    /// `<w:sz w:val="0"/>` on a run carrying a leader tab (§17.3.1.37), a
    /// verified crash vector. §17.3.2.38 requires a POSITIVE half-point
    /// measurement, but nothing rejects zero on the way in: `item.width / 0.0`
    /// was `+inf`, the `as usize` cast saturated to `usize::MAX`, and
    /// `leader_ch.repeat(count)` aborted the process on the PAINT path (which the
    /// open-the-document probe never reaches, which is why this one hid). A glyph
    /// with no advance never reaches the end of the tab, so no count fills it.
    #[test]
    fn tab_leader_count_is_zero_when_the_glyph_has_no_advance() {
        assert_eq!(tab_leader_count(500.0, 0.0), 0);
        assert_eq!(tab_leader_count(500.0, -12.0), 0);
        // A tab with no width has nothing to fill either.
        assert_eq!(tab_leader_count(0.0, 11.0), 0);
        // An infinite tab width refuses instead of saturating the cast.
        assert_eq!(tab_leader_count(f64::INFINITY, 11.0), 0);
        assert_eq!(tab_leader_count(f64::NAN, 11.0), 0);
    }

    /// Ordinary leaders are untouched — the one-glyph-per-pixel geometric bound
    /// cannot bind while the glyph advance is ≥ 1 px (any font above ~2.1 pt),
    /// because `floor(width / char_width) ≤ width` there already.
    #[test]
    fn tab_leader_count_leaves_real_leaders_exactly_as_they_were() {
        // A 9000-twip (450px) dotted TOC leader in an 11pt run:
        // char_width = 11 * 96/72 * 0.35 = 5.1333px → 87 dots, as before.
        assert_eq!(tab_leader_count(450.0, 11.0), 87);
        for &(w, pt) in &[(450.0, 11.0), (96.0, 12.0), (2112.0, 8.0), (33.0, 24.0)] {
            let unbounded = (w / (pt_to_px(pt) * 0.35)).floor() as usize;
            assert_eq!(tab_leader_count(w, pt), unbounded, "width={w} pt={pt}");
        }
    }

    /// A sub-pixel glyph advance (a ~0.5pt run, schema-valid under
    /// ST_HpsMeasure) is where the geometric bound bites: the count is the tab's
    /// own width in pixels, so the allocation depends on the tab, never on how
    /// small the font is.
    #[test]
    fn tab_leader_count_is_bounded_by_the_tab_it_paints_into() {
        assert_eq!(tab_leader_count(624.0, 0.5), 624);
        assert_eq!(tab_leader_count(624.0, 0.001), 624);
        // …and the bound is the tab width, not a fixed constant,
        assert_eq!(tab_leader_count(80.0, 0.001), 80);
        // up to the width of a few pages.
        assert_eq!(tab_leader_count(1e12, 0.5), 8448);
    }

    /// An empty text box at (10, 20), 200 by 100 px, filled and outlined as
    /// `fill` and `border` say, casting `shadow`.
    fn text_box(fill: Option<&str>, border: Option<&str>, shadow: Option<OuterShadow>) -> crate::wml::page::PositionedTextBox {
        crate::wml::page::PositionedTextBox {
            lines: Vec::new(),
            rows: Vec::new(),
            floats: Default::default(),
            x: 10.0,
            y: 20.0,
            width_px: 200.0,
            height_px: 100.0,
            behind_text: false,
            frame: TextBoxFrame {
                paint: crate::engine::shape::ShapePaint {
                    fill: fill.map(|c| crate::engine::shape::ShapeFill::Solid(c.to_string())),
                    outline: border.map(|c| crate::engine::shape::ShapeOutline { color: c.to_string(), width_px: 1.0, ..Default::default() }),
                    effects: crate::engine::effect::Effects { shadow, layered: None },
                    ..Default::default()
                },
                ..TextBoxFrame::default()
            },
        }
    }

    /// The outline of a text box with a glow is in the picture that glows, and is not drawn
    /// over its text again.
    #[test]
    fn a_glowing_text_box_has_one_outline() {
        use crate::engine::displaylist::{objects_with_effects, DrawCmd, RecordingPainter};
        let mut tb = text_box(Some("#eeeeee"), Some("#333333"), None);
        let list = crate::engine::typed_xml::read_first(br#"<a:effectLst><a:softEdge rad="9525"/></a:effectLst>"#).expect("a list");
        let effects = ooxml_dml::types::EGEffectProperties::EffectLst(Box::new(list));
        tb.frame.paint.effects = crate::engine::effect::Effects::of(&effects, &|_| None, Default::default());
        let rec = RecordingPainter::new();
        render_text_box(&rec, &tb, &HashMap::new(), &Default::default(), false).expect("the box paints");
        let cmds = rec.take();
        let is_outline = |cmd: &&DrawCmd| matches!(cmd, DrawCmd::StrokeRect { .. });
        assert_eq!(objects_with_effects(&cmds)[0].1.iter().filter(is_outline).count(), 1);
        assert_eq!(cmds.iter().filter(is_outline).count(), 0);
    }

    /// A Word text box casts its `a:outerShdw` (§20.1.8.45) from its fill, or
    /// from its outline when it has no fill, and never from both: a second
    /// shadow would darken the first where they meet and land inside the box.
    #[test]
    fn a_shadowed_text_box_casts_it_from_its_fill_or_its_outline() {
        use crate::engine::displaylist::{shadowed_draws, DrawCmd, RecordingPainter};
        let shadow = OuterShadow::of(Some("rgba(0,0,0,0.400)".into()), Some(50_800), Some(127_000), Some(0), Some(false), Default::default())
            .expect("a shadow 10 pt away draws");
        let cast = ("rgba(0,0,0,0.400)".to_string(), shadow.dx, shadow.dy, shadow.blur);
        let body = (10.0, 20.0, 200.0, 100.0);
        for (what, fill, border, want) in [
            ("filled and outlined", Some("#eeeeee"), Some("#333333"), DrawCmd::FillRect { x: body.0, y: body.1, w: body.2, h: body.3 }),
            ("filled only", Some("#eeeeee"), None, DrawCmd::FillRect { x: body.0, y: body.1, w: body.2, h: body.3 }),
            ("outlined only", None, Some("#333333"), DrawCmd::StrokeRect { x: body.0, y: body.1, w: body.2, h: body.3 }),
        ] {
            let rec = RecordingPainter::new();
            let tb = text_box(fill, border, Some(shadow.clone()));
            render_text_box(&rec, &tb, &HashMap::new(), &Default::default(), false).expect("the box paints");
            let cmds = rec.take();
            assert_eq!(shadowed_draws(&cmds), [(cast.clone(), &want)], "{what}: {cmds:?}");
        }
        // A box with neither casts nothing: there is no body to cast it.
        let rec = RecordingPainter::new();
        render_text_box(&rec, &text_box(None, None, Some(shadow)), &HashMap::new(), &Default::default(), false).expect("the box paints");
        let cmds = rec.take();
        assert_eq!(shadowed_draws(&cmds), [], "nothing drawn casts it: {cmds:?}");
    }
}
