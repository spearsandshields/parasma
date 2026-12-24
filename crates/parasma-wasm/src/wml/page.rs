//! Per-page layout — the streaming output home.
//!
//! Dependency-leaf data types for the paged document model: the page itself
//! (`PageLayout`), its elements (`PageElement` / `PagedLine` / `PagedTableRow` /
//! `PagedTableCell`), absolutely-positioned overlays (`AnchoredImageLayout` /
//! `PositionedTextBox`), and the block-level layout caches that feed page
//! assembly and stories (`BlockCache` / `CellBlock`). Everything else (render,
//! story and hdr/ftr layout, run_layout_impl, dbg) references these types, so
//! they move first.

use crate::engine::transform::{Transform, Xywh};
use crate::wml::border::BorderEdge;
use crate::wml::floating_table::FloatingTable;
use crate::wml::linebreak::{Item, LineSegment};
use crate::wml::paragraph::{
    paragraph_gap_parts, space_below, ParagraphCache, ParagraphGap, ParagraphLayout,
};
use crate::wml::table::{CellBorderEdge, TableCache};

// Table layout caches (§17.4) relocated to wml::table (TableCache /
// TableRowCache / TableCellCache + CellVAlign + content_height). CellBlock
// stays here — it bridges the paragraph cache (ParagraphCache) and the table
// cache (wml::table::TableCache).

// Paragraph/Table caches differ greatly in size; boxing the large variant is a
// deferred off-thread-enablement change (output-identical but ripples through
// every construct/match site).
#[allow(clippy::large_enum_variant)]
pub(crate) enum CellBlock {
    Paragraph(ParagraphCache),
    Table(TableCache),
}

/// One laid-out block of the body or of a story (`wml::story`), in document
/// order.
#[allow(clippy::large_enum_variant)] // see CellBlock: boxing deferred
pub(crate) enum BlockCache {
    Paragraph(ParagraphCache),
    Table(TableCache),
}

impl BlockCache {
    /// The table, if it stands outside the text (`wml::floating_table`).
    pub(crate) fn floating(&self) -> Option<&FloatingTable> {
        match self {
            BlockCache::Paragraph(_) => None,
            BlockCache::Table(table) => table.floating.as_deref(),
        }
    }

    /// The paragraph before block `at` of the text of `blocks`: none after a
    /// table in the text and at the start.
    pub(crate) fn paragraph_before(blocks: &[Self], at: usize) -> Option<&ParagraphLayout> {
        match blocks.get(..at)?.iter().rfind(|block| block.floating().is_none())? {
            BlockCache::Paragraph(cache) => Some(&cache.layout),
            BlockCache::Table(_) => None,
        }
    }

    /// The first of `blocks` that is in the text.
    pub(crate) fn first_in_text(blocks: &[Self]) -> Option<&Self> {
        blocks.iter().find(|block| block.floating().is_none())
    }

    /// Call `f` on each paragraph of the block, in the document's order: those in
    /// a table's cells, at any depth, as well.
    pub(crate) fn for_each_paragraph<'b>(&'b self, f: &mut dyn FnMut(&'b ParagraphCache)) {
        fn in_table<'b>(table: &'b TableCache, f: &mut dyn FnMut(&'b ParagraphCache)) {
            for block in table.rows.iter().flat_map(|row| &row.cells).flat_map(|cell| &cell.blocks) {
                match block {
                    CellBlock::Paragraph(cache) => f(cache),
                    CellBlock::Table(nested) => in_table(nested, f),
                }
            }
        }
        match self {
            BlockCache::Paragraph(cache) => f(cache),
            BlockCache::Table(table) => in_table(table, f),
        }
    }

    /// The space above the block where `prev` is the paragraph before it. A
    /// table has no space of its own, so above one it is what `prev` has below.
    pub(crate) fn gap_above(&self, prev: Option<&ParagraphLayout>) -> ParagraphGap {
        match self {
            BlockCache::Paragraph(cache) => paragraph_gap_parts(prev, &cache.layout),
            BlockCache::Table(_) => {
                let after = space_below(prev);
                ParagraphGap {
                    total: after,
                    above_edge: after,
                    own: 0.0,
                }
            }
        }
    }
}

// ─── Per-page layout (the streaming output) ──────────────────────────────────

// Clone: per-page layout checkpoints capture `current` as a WHOLE-struct clone
// (never a field list — carry-seeded pages start non-empty, and finish_page
// stamps header_rows/footer_rows beyond the obvious fields).
#[derive(Clone, Default)]
pub(crate) struct PageLayout {
    pub(crate) elements: Vec<PageElement>,
    pub(crate) header_lines: Vec<PagedLine>,
    pub(crate) footer_lines: Vec<PagedLine>,
    /// Header/footer tables (§17.10): block-level tables in the header/footer
    /// band are positioned into `PagedTableRow`s at the header/footer origin and
    /// painted in the same band as `header_lines`/`footer_lines`.
    pub(crate) header_rows: Vec<PagedTableRow>,
    pub(crate) footer_rows: Vec<PagedTableRow>,
    /// The floating pictures and text boxes of the header and the footer the
    /// page uses (§17.10, §20.4.2.3), placed on the page (`wml::hdr_ftr::Band::place`).
    /// They paint with the body's floats, behind or in front of the text by
    /// `behindDoc`, and they are not page content: they do not keep a page
    /// from being blank, do not move to another page, and cannot be selected
    /// or copied, like the rest of the band.
    pub(crate) header_floats: StoryFloats,
    pub(crate) footer_floats: StoryFloats,
    /// The frame the page's bands were placed against, kept for the field
    /// pass, which places a band again once the page count is known. Set on
    /// every finished page, banded or not; `None` on a page that was never
    /// finished (an inserted blank parity page).
    pub(crate) band_frame: Option<crate::wml::float_resolve::PageFrame>,
    pub(crate) anchored_images: Vec<AnchoredImageLayout>,
    pub(crate) positioned_text_boxes: Vec<PositionedTextBox>,
    /// The footnotes the page's text refers to, in its order: what a mark that
    /// counts afresh on each page depends on (`wml::notes::mark_on_page`).
    pub(crate) footnote_ids: Vec<i64>,
    /// The footnotes on the page, under their separator (`wml::note_area`). Its
    /// floats are not drawn.
    pub(crate) notes: PlacedStory,
    /// The page's position in the document, 1-based.
    pub(crate) page_number: usize,
    /// The number the page shows (§17.6.12: its section's restart and
    /// format).
    pub(crate) number: i64,
    pub(crate) number_style: crate::engine::counter::CounterStyle,
    /// Which of its section's headers and footers the page uses (§17.10.1),
    /// stamped with its bands. `None` on a page that has no header or footer
    /// band: the blank page before an odd- or even-page section.
    pub(crate) hdr_ftr_slot: Option<crate::wml::hdr_ftr::HdrFtrSlot>,
    /// Vertical column separator lines: (x, y_start, y_end) in absolute page px.
    pub(crate) col_separator_lines: Vec<(f64, f64, f64)>,
    /// Index of the `Section` this page belongs to (§17.6). Used to resolve the
    /// page's own `PageGeometry` (page size + margins) for paint and the
    /// `pageSize` API, so a mixed-size multi-section doc renders each section at
    /// its own dimensions. Defaults to 0 (the single-section / first-section
    /// case) — every single-section page stamps 0, preserving byte-identity.
    pub(crate) section_idx: usize,
}

/// See [`PageLayout::mark`]. The default is an empty page's.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct PageMark {
    elements: usize,
    images: usize,
    text_boxes: usize,
}

/// The floating pictures and text boxes a story places (§20.4.2.3): a
/// header's or footer's on the page, or those of a text box's table cells.
/// Or what a drawing group or canvas, or a text path, holds in place of a
/// story.
#[derive(Clone, Default)]
pub(crate) struct StoryFloats {
    pub(crate) images: Vec<AnchoredImageLayout>,
    pub(crate) text_boxes: Vec<PositionedTextBox>,
    /// The members of a drawing group (§20.4.2.39) or canvas (§20.4.2.41), in
    /// the order they paint, pictures and shapes among each other. Only the
    /// box of one of these has any, and it has nothing else. Where the code
    /// speaks of a placed group, a canvas is one too.
    pub(crate) members: Vec<PlacedDrawing>,
    /// The line of text a plain-text WordArt shape stretches across its
    /// box. Only the box of one has it, and it has nothing else.
    pub(crate) text_path: Option<Box<FittedTextPath>>,
}

/// A text path (Part 4 §19.1.2.23) laid out in its box
/// (`wml::render::layout_text_box`): its text in `style`, at `opacity`, and
/// the width the text has in that face, `None` where the face has no glyphs
/// for it.
#[derive(Clone)]
pub(crate) struct FittedTextPath {
    pub(crate) text: String,
    pub(crate) style: crate::engine::paint::RunStyle,
    pub(crate) opacity: f64,
    pub(crate) natural_width: Option<f64>,
}

impl StoryFloats {
    /// Every text box here, floating or a group's, in document order.
    pub(crate) fn boxes(&self) -> impl DoubleEndedIterator<Item = &PositionedTextBox> {
        let members = self.members.iter().filter_map(|m| match m {
            PlacedDrawing::TextBox(tb) => Some(tb),
            PlacedDrawing::Image(_) => None,
        });
        self.text_boxes.iter().chain(members)
    }

    /// [`boxes`](Self::boxes), to change.
    pub(crate) fn boxes_mut(&mut self) -> impl Iterator<Item = &mut PositionedTextBox> {
        let members = self.members.iter_mut().filter_map(|m| match m {
            PlacedDrawing::TextBox(tb) => Some(tb),
            PlacedDrawing::Image(_) => None,
        });
        self.text_boxes.iter_mut().chain(members)
    }
}

/// A story placed in its host (`wml::story::position_story`): its lines,
/// its table rows, and the floats it places.
#[derive(Clone, Default)]
pub(crate) struct PlacedStory {
    pub(crate) lines: Vec<PagedLine>,
    pub(crate) rows: Vec<PagedTableRow>,
    pub(crate) floats: StoryFloats,
}

impl PlacedStory {
    /// Whether no line and no row of it is placed.
    pub(crate) fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.rows.is_empty()
    }

    /// Put all of `more` after its own.
    pub(crate) fn append(&mut self, mut more: Self) {
        self.floats.images.append(&mut more.floats.images);
        self.floats.text_boxes.append(&mut more.floats.text_boxes);
        self.append_text(more);
    }

    /// Put the lines and rows of `more` after its own, without its floats.
    pub(crate) fn append_text(&mut self, mut more: Self) {
        self.lines.append(&mut more.lines);
        self.rows.append(&mut more.rows);
    }

    /// Move its lines and rows down by `dy`.
    pub(crate) fn shift_down(&mut self, dy: f64) {
        self.lines.iter_mut().for_each(|line| line.baseline_y += dy);
        self.rows.iter_mut().for_each(|row| row.shift_down(dy));
    }
}

/// A floating text box placed on a page, or a Word shape, group or canvas
/// placed as one: its frame at `(x, y)`, and its story's lines, table rows
/// and the floats its table cells hold, or a group's members, in box-local
/// coordinates.
#[derive(Clone)]
pub(crate) struct PositionedTextBox {
    pub(crate) lines: Vec<PagedLine>,
    pub(crate) rows: Vec<PagedTableRow>,
    pub(crate) floats: StoryFloats,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width_px: f64,
    pub(crate) height_px: f64,
    pub(crate) behind_text: bool,
    pub(crate) frame: crate::wml::drawing::TextBoxFrame,
}

#[derive(Clone)]
pub(crate) struct AnchoredImageLayout {
    pub(crate) rel_id: String,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width_px: f64,
    pub(crate) height_px: f64,
    pub(crate) behind_text: bool,
    /// Anchored-image copy — the document-order id of the
    /// paragraph this float is ANCHORED to, or `None` for carriers built
    /// outside the capture walk. INERT for normal render (never read on any
    /// layout/draw path — byte-identity holds); read ONLY by
    /// `paint_selection_pass` to tint a float whose anchor paragraph falls
    /// inside the active text selection.
    pub(crate) anchor_para: Option<u32>,
    pub(crate) style: Option<Box<crate::engine::images::PictureStyle>>,
}

/// A picture or a text box placed in its host, in the host's space: a float
/// of a table cell, one a page keeps while it is laid out again, or a member
/// of a drawing group.
// One per drawing, so the text box's size is moot; boxing it grew the
// shipped wasm by about 600 gzip bytes (measured).
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub(crate) enum PlacedDrawing {
    Image(AnchoredImageLayout),
    TextBox(PositionedTextBox),
}

impl PlacedDrawing {
    /// Its frame's top-left.
    pub(crate) fn origin(&self) -> (f64, f64) {
        match self {
            PlacedDrawing::Image(ai) => (ai.x, ai.y),
            PlacedDrawing::TextBox(tb) => (tb.x, tb.y),
        }
    }

    /// Queue a float of a table cell in its cell's host with its top-left
    /// moved to `(x, y)` in the host's space: the page, a header or footer
    /// band (both in page space), or a text box (box-local). The one place a
    /// cell float leaves its cell: the body's whole-row and split-row emits
    /// (`lib.rs`) and `TableCache::place_row`, which places the rows of a
    /// band's or a text box's table, all come here, so a split cell's logo is
    /// placed the same way an unsplit one's is.
    pub(crate) fn emit_at(
        &self,
        x: f64,
        y: f64,
        images: &mut Vec<AnchoredImageLayout>,
        text_boxes: &mut Vec<PositionedTextBox>,
    ) {
        match self {
            PlacedDrawing::Image(ai) => images.push(AnchoredImageLayout { x, y, ..ai.clone() }),
            PlacedDrawing::TextBox(tb) => text_boxes.push(PositionedTextBox { x, y, ..tb.clone() }),
        }
    }
}

impl AnchoredImageLayout {
    /// The picture's frame on the page, before it turns.
    pub(crate) fn frame(&self) -> crate::engine::transform::Xywh {
        (self.x, self.y, self.width_px, self.height_px)
    }

    /// How the picture turns on its frame.
    pub(crate) fn transform(&self) -> crate::engine::transform::Transform {
        crate::engine::transform::Transform::of_style(self.style.as_deref())
    }
}

impl PageLayout {
    pub(crate) fn new() -> Self {
        Self {
            elements: Vec::new(),
            header_lines: Vec::new(),
            footer_lines: Vec::new(),
            header_rows: Vec::new(),
            footer_rows: Vec::new(),
            header_floats: StoryFloats::default(),
            footer_floats: StoryFloats::default(),
            band_frame: None,
            anchored_images: Vec::new(),
            positioned_text_boxes: Vec::new(),
            footnote_ids: Vec::new(),
            notes: PlacedStory::default(),
            page_number: 0,
            number: 0,
            number_style: crate::engine::counter::CounterStyle::Decimal,
            hdr_ftr_slot: None,
            col_separator_lines: Vec::new(),
            section_idx: 0,
        }
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.elements.is_empty() && self.anchored_images.is_empty() && self.positioned_text_boxes.is_empty()
    }
    pub(crate) fn push(&mut self, elem: PageElement) {
        self.elements.push(elem);
    }
    /// Draw a floating object where it has been placed.
    pub(crate) fn place(&mut self, drawing: PlacedDrawing) {
        match drawing {
            PlacedDrawing::Image(picture) => self.anchored_images.push(picture),
            PlacedDrawing::TextBox(text_box) => self.positioned_text_boxes.push(text_box),
        }
    }

    /// Put a placed story in the page's text.
    pub(crate) fn put(&mut self, story: PlacedStory) {
        self.elements.extend(story.lines.into_iter().map(PageElement::Line));
        self.elements.extend(story.rows.into_iter().map(PageElement::TableRow));
        self.anchored_images.extend(story.floats.images);
        self.positioned_text_boxes.extend(story.floats.text_boxes);
    }

    /// How much is on the page now. What is put on it later comes after that.
    pub(crate) fn mark(&self) -> PageMark {
        PageMark {
            elements: self.elements.len(),
            images: self.anchored_images.len(),
            text_boxes: self.positioned_text_boxes.len(),
        }
    }

    /// Take off the page the text and the floats put on it since `mark`. The
    /// notes the text refers to are kept apart (`wml::note_area`), and stay.
    pub(crate) fn rewind(&mut self, mark: PageMark) {
        self.elements.truncate(mark.elements);
        self.anchored_images.truncate(mark.images);
        self.positioned_text_boxes.truncate(mark.text_boxes);
    }

    /// The page's header (`header`) or footer as placed: its lines, its
    /// table rows and its floats.
    pub(crate) fn band(&self, header: bool) -> (&[PagedLine], &[PagedTableRow], &StoryFloats) {
        if header {
            (&self.header_lines, &self.header_rows, &self.header_floats)
        } else {
            (&self.footer_lines, &self.footer_rows, &self.footer_floats)
        }
    }

    /// [`band`](Self::band), to change.
    pub(crate) fn band_mut(&mut self, header: bool) -> (&mut Vec<PagedLine>, &mut Vec<PagedTableRow>, &mut StoryFloats) {
        if header {
            (&mut self.header_lines, &mut self.header_rows, &mut self.header_floats)
        } else {
            (&mut self.footer_lines, &mut self.footer_rows, &mut self.footer_floats)
        }
    }

    /// Put a placed header (`header`) or footer on the page.
    pub(crate) fn set_band(&mut self, header: bool, band: PlacedStory) {
        let (lines, rows, floats) = self.band_mut(header);
        (*lines, *rows, *floats) = (band.lines, band.rows, band.floats);
    }

    /// The floating pictures and text boxes of the page's header and footer,
    /// the header's first, as they paint on each side of their text.
    pub(crate) fn band_floats(&self) -> [(&[AnchoredImageLayout], &[PositionedTextBox]); 2] {
        [
            (&self.header_floats.images, &self.header_floats.text_boxes),
            (&self.footer_floats.images, &self.footer_floats.text_boxes),
        ]
    }

    /// The floating pictures and text boxes of the page's body.
    pub(crate) fn body_floats(&self) -> (&[AnchoredImageLayout], &[PositionedTextBox]) {
        (&self.anchored_images, &self.positioned_text_boxes)
    }
}

/// One clickable link on a page: its rectangle in layout px and its target,
/// `"url:…"` or `"anchor:…"` (`Item::link`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LinkRect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
    pub(crate) target: std::rc::Rc<str>,
}

impl PageLayout {
    /// The page's clickable links (§17.16.22): one rectangle per run of
    /// neighbouring items sharing a target, wherever the page draws text: its
    /// header and footer, its body lines and table cells, its notes, and the text
    /// boxes set in any of them or floating on the page or in its header or
    /// footer. A click takes the first rectangle that holds it, so they come
    /// last drawn first: the body's before the header's and the footer's,
    /// which are drawn under it, and in each layer the boxes floating in
    /// front of its text, its text, then those behind it.
    pub(crate) fn link_rects(&self) -> Vec<LinkRect> {
        let mut out = Vec::new();
        let floating = |boxes: &[&[PositionedTextBox]], behind: bool, out: &mut Vec<LinkRect>| {
            for tb in boxes.iter().rev().flat_map(|boxes| boxes.iter()).filter(|tb| tb.behind_text == behind) {
                let frame = (tb.x, tb.y, tb.width_px, tb.height_px);
                link_rects_in_box(&tb.lines, &tb.rows, &tb.floats, frame, tb.frame.text_transform, out);
            }
        };
        let body = [self.body_floats().1];
        floating(&body, false, &mut out);
        for el in &self.elements {
            match el {
                PageElement::Line(line) => link_rects_in(std::slice::from_ref(line), &[], &mut out),
                PageElement::TableRow(row) => {
                    link_rects_in(&[], std::slice::from_ref(row), &mut out)
                }
            }
        }
        link_rects_in(&self.notes.lines, &self.notes.rows, &mut out);
        floating(&body, true, &mut out);
        let band = self.band_floats().map(|(_, boxes)| boxes);
        floating(&band, false, &mut out);
        link_rects_in(&self.footer_lines, &self.footer_rows, &mut out);
        link_rects_in(&self.header_lines, &self.header_rows, &mut out);
        floating(&band, true, &mut out);
        out
    }
}

/// Where `rect`, box-local in a text box drawn in `frame`, lies on the page:
/// moved by the frame's origin, and the upright box it covers once the box's
/// text turns by `turn`.
///
/// Deviation, declared: in a turned box a rectangle stays upright (the box
/// it covers), not turned with the text.
pub(crate) fn rect_in_box(frame: Xywh, turn: Transform, rect: Xywh) -> Xywh {
    let (x, y, w, h) = rect;
    turn.bounds_in(frame, (x + frame.0, y + frame.1, w, h))
}

/// The link rectangles of a text box drawn in `frame`, its text turned by
/// `turn`: those of the boxes it holds, the last drawn first, then those of
/// its own lines and rows.
///
/// Declared: a box floating behind the text of a box's table cell comes
/// before that text's links too, though it is drawn under them.
fn link_rects_in_box(lines: &[PagedLine], rows: &[PagedTableRow], floats: &StoryFloats, frame: Xywh, turn: Transform, out: &mut Vec<LinkRect>) {
    let before = out.len();
    for tb in floats.boxes().rev() {
        let frame = (tb.x, tb.y, tb.width_px, tb.height_px);
        link_rects_in_box(&tb.lines, &tb.rows, &tb.floats, frame, tb.frame.text_transform, out);
    }
    link_rects_in(lines, rows, out);
    for r in &mut out[before..] {
        (r.x, r.y, r.w, r.h) = rect_in_box(frame, turn, (r.x, r.y, r.w, r.h));
    }
}

/// The link rectangles of `lines` and of the lines of `rows`' cells, each
/// run of neighbouring items with one target merged into the one rectangle
/// that holds them, and those of the text boxes set in the lines, where the
/// box draws them. Text is as tall as its line; a picture or shape is the
/// upright box it covers where it draws, without the room round it.
fn link_rects_in(lines: &[PagedLine], rows: &[PagedTableRow], out: &mut Vec<LinkRect>) {
    let cell_lines = rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.lines);
    for line in lines.iter().chain(cell_lines) {
        for seg in &line.segments {
            let mut x = seg.x_start;
            let mut run: Option<LinkRect> = None;
            for item in &seg.items {
                let drawn = item.drawn_at(x, line.baseline_y);
                let (ix, iy, w, h) = drawn.map_or((x, line.top(), item.width, line.line_height), |(frame, turn)| turn.bounds(frame));
                match (&item.link, run.as_mut()) {
                    (Some(t), Some(r)) if r.target == *t => {
                        let (right, bottom) = ((r.x + r.w).max(ix + w), (r.y + r.h).max(iy + h));
                        (r.x, r.y) = (r.x.min(ix), r.y.min(iy));
                        (r.w, r.h) = (right - r.x, bottom - r.y);
                    }
                    (link, _) => {
                        out.extend(run.take());
                        run = link.as_ref().map(|t| LinkRect { x: ix, y: iy, w, h, target: t.clone() });
                    }
                }
                if let (Some(tb), Some((frame, _))) = (&item.text_box, drawn) {
                    link_rects_in_box(&tb.lines, &tb.rows, &tb.floats, frame, tb.frame.text_transform, out);
                }
                x += item.width;
            }
            out.extend(run);
        }
    }
}

#[derive(Clone)]
pub(crate) enum PageElement {
    Line(PagedLine),
    TableRow(PagedTableRow),
}

/// `PagedLine::para` for lines that carry no captured paragraph
/// id (header/footer, textbox interior, the notes' separators — the streams
/// excluded from selection). The lines of the text and of the notes, a table cell's
/// too, carry the real id propagated from `ParagraphCache::para_id`.
pub(crate) const PARA_SENTINEL: u32 = u32::MAX;

/// A line as positioned on a specific page. Coordinates are absolute within
/// the page's coordinate space (top-left origin).
#[derive(Clone, Default)]
pub(crate) struct PagedLine {
    /// Always ≥1. The non-float case is a single full-width segment.
    pub(crate) segments: Vec<LineSegment>,
    /// The id of the paragraph this line belongs
    /// to (from `ParagraphCache::para_id`), or `PARA_SENTINEL` for non-captured
    /// streams (hdr/ftr, the notes' separators, textbox). Every painted line knows its
    /// paragraph so `hitTest` can return `TextPos.para` and `selectionRects` can
    /// filter lines by paragraph range.
    pub(crate) para: u32,
    pub(crate) baseline_y: f64,
    /// How far below the line's top its baseline is.
    pub(crate) ascent: f64,
    pub(crate) para_shading: Option<String>,
    pub(crate) line_height: f64,
    /// The sides of the paragraph's box ([`ParagraphLayout::box_sides`]).
    pub(crate) content_left: f64,
    pub(crate) content_right: f64,
    /// Boxed: few lines have borders, and a line is the page's commonest
    /// element.
    pub(crate) border_top: Option<Box<BorderEdge>>,
    pub(crate) border_bottom: Option<Box<BorderEdge>>,
    pub(crate) border_left: Option<Box<BorderEdge>>,
    pub(crate) border_right: Option<Box<BorderEdge>>,
    /// Absolute page-x of each bar-tab rule (§17.18.84 "bar") crossing this
    /// line: a vertical line spanning the line box on EVERY line of the
    /// paragraph, never a text-advance stop. Empty for the overwhelming
    /// common case (paint is skipped entirely). Computed per placement site
    /// from `ParagraphCache::tab_stops` (bar positions are leading-edge
    /// relative per §17.3.1.37, so the site's column/cell edges resolve them).
    pub(crate) bar_tabs: Vec<f64>,
    pub(crate) is_first_line: bool,
    pub(crate) is_last_line: bool,
}

impl PagedLine {
    /// The drawings set in the line, each with where it draws
    /// ([`Item::drawn_at`]).
    pub(crate) fn drawings(&self) -> impl Iterator<Item = (&Item, Xywh, Transform)> {
        self.segments.iter().flat_map(|seg| {
            seg.items.iter().scan(seg.x_start, |x, item| {
                let at = *x;
                *x += item.width;
                Some((item, at))
            })
        })
        .filter_map(|(item, x)| item.drawn_at(x, self.baseline_y).map(|(frame, turn)| (item, frame, turn)))
    }

    /// Where the line starts, and with it what marks the line: a selection, a
    /// link, the area a click reads. It is `line_height` tall.
    pub(crate) fn top(&self) -> f64 {
        self.baseline_y - self.ascent
    }

    /// Give line `li` of a paragraph's `n` lines its paragraph decoration:
    /// shading, borders (the top on the first line, the bottom on the last)
    /// and the sides of its box between the container's text edges
    /// `left`..`right`. For hosts that place paragraph lines
    /// themselves: table cells, headers and footers, notes, text boxes.
    pub(crate) fn decorated(
        mut self,
        layout: &ParagraphLayout,
        li: usize,
        n: usize,
        left: f64,
        right: f64,
    ) -> Self {
        self.para_shading = layout.shading_color.clone();
        self.border_top = layout.border_top.clone();
        self.border_bottom = layout.border_bottom.clone();
        self.border_left = layout.border_left.clone();
        self.border_right = layout.border_right.clone();
        self.is_first_line = li == 0;
        self.is_last_line = li + 1 == n;
        (self.content_left, self.content_right) = layout.box_sides(left, right);
        self
    }

    /// This line moved right by `dx` and down by `dy`: a text box's line
    /// put on the page at the box's origin.
    pub(crate) fn offset(&self, dx: f64, dy: f64) -> PagedLine {
        PagedLine {
            para: self.para,
            segments: self
                .segments
                .iter()
                .map(|s| LineSegment {
                    x_start: dx + s.x_start,
                    ..s.clone()
                })
                .collect(),
            baseline_y: dy + self.baseline_y,
            ascent: self.ascent,
            para_shading: self.para_shading.clone(),
            line_height: self.line_height,
            content_left: dx + self.content_left,
            content_right: dx + self.content_right,
            border_top: self.border_top.clone(),
            border_bottom: self.border_bottom.clone(),
            border_left: self.border_left.clone(),
            border_right: self.border_right.clone(),
            bar_tabs: self.bar_tabs.iter().map(|&x| dx + x).collect(),
            is_first_line: self.is_first_line,
            is_last_line: self.is_last_line,
        }
    }
}

#[cfg(test)]
impl StoryFloats {
    /// Serialize a drawing group's members into the oracle ITEM stream, one
    /// line each (a shape's frame, a picture's key), `indent` before them,
    /// and the lines of their stories after them: nothing for what is no
    /// group. Where each stands is the LINE stream's.
    pub(crate) fn dump_members_into(&self, out: &mut String, indent: &str, styles: &mut Vec<String>, glyphs: &mut GlyphStream) {
        use std::fmt::Write;
        for (i, member) in self.members.iter().enumerate() {
            match member {
                PlacedDrawing::Image(ai) => {
                    let _ = writeln!(out, "{indent}G{i} rel{:?} turn{:?}", ai.rel_id, ai.transform());
                }
                PlacedDrawing::TextBox(tb) => {
                    let _ = write!(out, "{indent}G{i} {:.2}x{:.2} ", tb.width_px, tb.height_px);
                    tb.frame.dump_into(out);
                    out.push('\n');
                    let cells = tb.rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.lines);
                    for (li, l) in tb.lines.iter().chain(cells).enumerate() {
                        l.dump_into(out, &format!("GL{li}"), &format!("{indent}  "), styles, glyphs);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
impl PagedLine {
    /// Serialize this line and every item on it into the oracle ITEM stream
    /// `tag` names the stream (body / header / cell / textbox …);
    /// `indent` is prefixed to every emitted line.
    ///
    /// The opening exhaustive destructure (NO rest-dots) is a COMPILE-TIME
    /// completeness guard, the pattern `CellStyle::hash_into` (sml/model.rs)
    /// established: adding a field to `PagedLine` fails to compile until it is
    /// bound here and a decision recorded about which stream owns it. Before this
    /// existed the oracle read 5 of 12 fields, so dropping every paragraph
    /// border, every shading and every bar-tab rule left all 21 pins green
    /// (measured).
    ///
    /// The `_`-bound fields are the LINE stream's, deliberately: this stream
    /// is COORDINATE-FREE so that a pure repositioning reds `geometry_dump` alone
    /// and leaves the item snapshot byte-identical. `bar_tabs` contributes its
    /// COUNT only for the same reason (its values are absolute page-x).
    pub(crate) fn dump_into(
        &self, out: &mut String, tag: &str, indent: &str, styles: &mut Vec<String>,
        glyphs: &mut GlyphStream,
    ) {
        use std::fmt::Write;
        glyphs.begin_line(indent, tag);
        let PagedLine {
            segments, para, para_shading, border_top, border_bottom, border_left,
            border_right, bar_tabs, is_first_line, is_last_line,
            // ── owned by the LINE stream (`geometry_dump`) — see the doc above ──
            baseline_y: _, ascent: _, line_height: _, content_left: _, content_right: _,
        } = self;
        let _ = write!(out, "{indent}{tag} p{para} f{} l{} segs{}",
            *is_first_line as u8, *is_last_line as u8, segments.len());
        if let Some(s) = para_shading {
            let _ = write!(out, " shade{s:?}");
        }
        for (name, edge) in [("bt", border_top), ("bb", border_bottom),
                             ("bl", border_left), ("br", border_right)] {
            if let Some(e) = edge {
                let _ = write!(out, " {name}={}/{:.2}/{:.2}", e.line.color, e.line.width_px, e.space_px);
                if e.line.style != crate::engine::border::LineStyle::Single {
                    let _ = write!(out, "/{:?}", e.line.style);
                }
            }
        }
        if !bar_tabs.is_empty() {
            let _ = write!(out, " bars{}", bar_tabs.len());
        }
        out.push('\n');
        for (si, seg) in segments.iter().enumerate() {
            let _ = writeln!(out, "{indent}  S{si} n{}", seg.items.len());
            glyphs.begin_segment(si);
            for (ii, it) in seg.items.iter().enumerate() {
                let _ = write!(out, "{indent}    i{ii} ");
                it.dump_into(out, styles, glyphs);
                out.push('\n');
                // A text box riding on an item carries its own interior lines
                // and table rows — a whole nested stream `geometry_dump` drops
                // entirely.
                if let Some(tb) = &it.text_box {
                    for (li, l) in tb.lines.iter().enumerate() {
                        l.dump_into(out, &format!("TBL{li}"), &format!("{indent}      "), styles, glyphs);
                    }
                    for (ri, row) in tb.rows.iter().enumerate() {
                        let _ = writeln!(out, "{indent}      TBT{ri} cells{}", row.cells.len());
                        for (ci, cell) in row.cells.iter().enumerate() {
                            for (cl, l) in cell.lines.iter().enumerate() {
                                l.dump_into(out, &format!("TBC{ci}L{cl}"), &format!("{indent}        "), styles, glyphs);
                            }
                        }
                    }
                    tb.floats.dump_members_into(out, &format!("{indent}      "), styles, glyphs);
                }
            }
        }
        glyphs.end_line();
    }
}

// ─── The GLYPH stream ───────────────────────────────────────────────────────
//
// The third orthogonal stream. `geometry_dump` says where line boxes SIT and
// `content_dumps` says what IS on them — including, per shaped run, its glyph COUNT
// and its TOTAL advance (`sh{N}g adv{…}`). Everything INSIDE a run was unpinned,
// and measurably so: reversing the per-glyph advance vector while holding the
// total constant, shifting every glyph's `x_offset` by half a pixel, shifting
// every `y_offset` by half a pixel, and collapsing every interior cluster each
// left the entire suite green.
//
// This stream is emitted BY THE ITEM WALK rather than by a second traversal of
// `viewer.pages`, so "which lines and items exist, in what order" is one rule
// spelled once. It writes to its own buffer and its own golden file, so the ITEM
// goldens stay byte-identical — the same additive property that let the ITEM
// stream be added over the LINE hashes with no re-baseline.
//
// It is INTERNED: the body addresses one vocabulary row per DISTINCT glyph
// vector. That is not cosmetic — the corpus is overwhelmingly Latin text at a
// handful of (face, size) pairs, so `oracle-flow`'s 2,196 shaped runs collapse
// to 310 rows. A shaping regression then shows up as one changed table row plus
// the run references that migrated, which is exactly the reviewable `git diff` a
// hex digest per run would have destroyed.
//
// NO FIXTURE IS EXCLUDED, and that was checked rather than assumed. There is a
// known nondeterministic input to layout: `FontCache::resolve_default_font` breaks
// its cut tie with `min_by` over a `HashMap`, so a run whose family is neither
// loaded nor aliased gets an arbitrary cut per PROCESS. It cannot reach these
// fixtures — no golden carries the un-normalized `fam"Calibri"` that opens that
// door, the only unresolved family present (`fam""`, 18 occurrences) belongs to
// math ATOM items which shape nothing themselves, and the math glyphs hanging off
// them route through `XITS Math`, loaded in exactly one cut. Confirmed
// empirically: five fresh-process suite runs, byte-identical goldens each time.
// If that tie-break is fixed, this stream is the instrument that proves shaping was not
// to blame — the "LINE red / ITEM green is itself a diagnosis" split, one layer
// further down.

/// Accumulates the oracle GLYPH stream while `PagedLine::dump_into` walks a
/// document. One instance per dump; `finish` renders it.
///
/// Addressing MIRRORS the ITEM stream: a row is `{indent}{tag} tok tok …` under
/// the same `L3` / `T4C1L0` / `HC0L1` / `BL2` tags, and the Nth token is the Nth
/// ITEM of that line (`-` where an item shaped nothing, `|` between segments),
/// so a red row is looked up directly in `{name}.items.txt`. Inserting one item
/// therefore shifts ONE row, not every subsequent record.
///
/// Rows with no shaped run at all are dropped, and trailing placeholders trimmed
/// — a body that is mostly `-` teaches a reader nothing.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct GlyphStream {
    /// Distinct `ShapedRun::dump_body` strings in first-appearance order.
    vocab: Vec<String>,
    /// One reserved slot per `begin_line`, filled by its `end_line`. A slot is
    /// reserved on OPEN so a nested text-box line, which necessarily finishes
    /// first, still lands AFTER its parent — matching the ITEM stream's order.
    rows: Vec<String>,
    /// Open (nested) lines: `(slot, prefix, tokens)`.
    open: Vec<(usize, String, Vec<String>)>,
}

#[cfg(test)]
impl GlyphStream {
    pub(crate) fn begin_line(&mut self, indent: &str, tag: &str) {
        self.rows.push(String::new());
        self.open.push((self.rows.len() - 1, format!("{indent}{tag}"), Vec::new()));
    }

    /// Segment boundary within the open line. Emitted as `|` so a token's index
    /// resolves to (segment, item) exactly as the ITEM stream's `S{si}`/`i{ii}`.
    pub(crate) fn begin_segment(&mut self, si: usize) {
        if si > 0 {
            self.push_token("|".to_string());
        }
    }

    pub(crate) fn push_token(&mut self, tok: String) {
        if let Some((_, _, toks)) = self.open.last_mut() {
            toks.push(tok);
        }
    }

    /// Intern one shaped run, returning its vocabulary reference.
    pub(crate) fn intern(&mut self, run: &crate::engine::fonts::ShapedRun) -> String {
        let body = run.dump_body();
        let i = self.vocab.iter().position(|v| *v == body).unwrap_or_else(|| {
            self.vocab.push(body);
            self.vocab.len() - 1
        });
        format!("g{i}")
    }

    pub(crate) fn end_line(&mut self) {
        let Some((slot, prefix, mut toks)) = self.open.pop() else { return };
        while matches!(toks.last().map(String::as_str), Some("-") | Some("|")) {
            toks.pop();
        }
        if toks.iter().any(|t| t != "-" && t != "|") {
            self.rows[slot] = format!("{prefix} {}\n", toks.join(" "));
        }
    }

    /// Vocabulary table first (a reader meets the glyph vectors before the rows
    /// that cite them), then the body — the same head/body shape `content_dumps`
    /// uses for its `RunStyle` intern table.
    pub(crate) fn finish(self) -> String {
        let mut out = String::new();
        for (i, body) in self.vocab.iter().enumerate() {
            out.push_str(&format!("g{i} {body}\n"));
        }
        for row in &self.rows {
            out.push_str(row);
        }
        out
    }
}

/// A table row, or the part of it on one page. Its cells stand side by side
/// from `y_top`, each in its own box, which runs from the middle of the border
/// above it to the middle of the one below
/// ([`TableCache::paged_row`](crate::wml::table::TableCache::paged_row)).
#[derive(Clone)]
pub(crate) struct PagedTableRow {
    pub(crate) cells: Vec<PagedTableCell>,
    pub(crate) y_top: f64,
    pub(crate) height_px: f64,
}

#[derive(Clone)]
pub(crate) struct PagedTableCell {
    /// The cell's lines and those of the tables nested in it, in the
    /// document's order.
    pub(crate) lines: Vec<PagedLine>,
    /// The rows of the tables nested in the cell (§17.4.65), at any depth, an
    /// outer row before those in its cells: the fills and borders to draw
    /// under `lines`, which holds their text. So their own cells have no
    /// lines and nest nothing.
    pub(crate) nested: Vec<PagedTableRow>,
    pub(crate) x: f64,
    pub(crate) width_px: f64,
    /// How tall its box is: as its row, or where it is merged over more of
    /// them (§17.4.84), as those on the page. Its side borders are its row's
    /// part of them all the same.
    pub(crate) height_px: f64,
    pub(crate) fill_color: Option<String>,
    /// Its box is that of a cell above it on the page; it has only borders.
    pub(crate) v_merged_away: bool,
    pub(crate) border_top: Option<CellBorderEdge>,
    pub(crate) border_bottom: Option<CellBorderEdge>,
    pub(crate) border_left: Option<CellBorderEdge>,
    pub(crate) border_right: Option<CellBorderEdge>,
    pub(crate) diagonals: Option<Box<crate::wml::table::CellDiagonals>>,
}

impl PagedTableRow {
    /// A row of `cells`, each as tall as the row.
    pub(crate) fn new(mut cells: Vec<PagedTableCell>, y_top: f64, height_px: f64) -> Self {
        cells.iter_mut().for_each(|c| c.height_px = height_px);
        PagedTableRow { cells, y_top, height_px }
    }

    /// Where what the row draws ends: a merged cell's box reaches below it.
    pub(crate) fn drawn_bottom(&self) -> f64 {
        self.y_top + self.cells.iter().filter(|c| !c.v_merged_away).map(|c| c.height_px).fold(self.height_px, f64::max)
    }

    /// Move the row, and what its cells hold, down by `dy`.
    pub(crate) fn shift_down(&mut self, dy: f64) {
        self.y_top += dy;
        for cell in &mut self.cells {
            cell.lines.iter_mut().for_each(|line| line.baseline_y += dy);
            cell.nested.iter_mut().for_each(|row| row.shift_down(dy));
        }
    }

    /// This row moved right by `dx` and down by `dy`: a text box's table row
    /// put on the page at the box's origin.
    pub(crate) fn offset(&self, dx: f64, dy: f64) -> PagedTableRow {
        let cells = self.cells.iter().map(|c| PagedTableCell {
            lines: c.lines.iter().map(|l| l.offset(dx, dy)).collect(),
            nested: c.nested.iter().map(|r| r.offset(dx, dy)).collect(),
            x: dx + c.x,
            width_px: c.width_px,
            height_px: c.height_px,
            fill_color: c.fill_color.clone(),
            v_merged_away: c.v_merged_away,
            border_top: c.border_top.clone(),
            border_bottom: c.border_bottom.clone(),
            border_left: c.border_left.clone(),
            border_right: c.border_right.clone(),
            diagonals: c.diagonals.clone(),
        }).collect();
        PagedTableRow { cells, y_top: dy + self.y_top, height_px: self.height_px }
    }
}
