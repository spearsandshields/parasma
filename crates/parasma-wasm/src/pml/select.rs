//! PML (PowerPoint) text + image selection + copy.
//!
//! PowerPoint's selection model CLAMPS to ONE target: a click/drag inside
//! a single shape (or table cell) selects that target's text; a drag that
//! leaves the target does NOT extend into another — it clamps to the target's
//! nearest edge. A cross-target drag / a click on a picture selects the OBJECT
//! instead (the plugin probes objects first). Multi-shape text is a deferred
//! follow-on.
//!
//! All geometry is that of [`lay`], the lines that the paint draws, so hit-test and rects can
//! never drift from what is painted. A turned shape's text is laid upright and turned
//! like its paint: a point is turned back before it is resolved, and a
//! highlight is drawn under the text's turn. These are all NEW READS + an
//! ADDITIVE paint pass that fires ONLY when a selection is set, so a
//! no-selection slide render stays byte-identical (the PML render pins hold).
//!
//! The text position is `PmlPos { slide, target, para, byte }` — `byte` indexes
//! the typed text of the target's paragraph ([`BodyParagraph::text`]), as the search does.
//! Extraction reuses the shared flavor-neutral
//! `DocFragment` (`engine::fragment` — a PML shape/cell is paragraphs+runs; NO
//! PML-specific text serializer), so the TS text/plain +
//! text/html flavors are shared.

use std::ops::Range;
use std::rc::Rc;

use crate::engine::displaylist::DisplayList;
use crate::engine::images::as_shown;
use crate::engine::paint::Painter;
use crate::engine::text_body::{BodyParagraph, BodyRun, ParaAlign, BREAK};
use crate::engine::text_lines::{lay, Laid, Room};
use crate::engine::transform::Mat;

use super::shape::{SlideObject, SlidePage, SlidePicture};
use crate::engine::fonts::FontCache;
use crate::engine::fragment::{Block, DocFragment, FragList, FragPara, FragRun, SelRect};

/// The one target a PML text selection is clamped to (one shape or cell). A `Shape`
/// and the `table` of a `TableCell` are places in `SlidePage.objects`, and `cell` is
/// one in the cells of that table, which are the same as long as the deck is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PmlTarget {
    Shape(usize),
    TableCell { table: usize, cell: usize },
}

impl PmlTarget {
    /// Wire encoding `(kind, a, b)` for the scalar wasm exports: kind 0 = shape
    /// (`a` = its place), 1 = tableCell (`a` = that of the table, `b` = that of the cell).
    pub(crate) fn to_wire(self) -> (i32, u32, u32) {
        match self {
            PmlTarget::Shape(s) => (0, s as u32, 0),
            PmlTarget::TableCell { table, cell } => (1, table as u32, cell as u32),
        }
    }

    /// Decode a `(kind, a, b)` wire triple. Returns `None` for an unknown kind.
    pub(crate) fn from_wire(kind: i32, a: u32, b: u32) -> Option<PmlTarget> {
        match kind {
            0 => Some(PmlTarget::Shape(a as usize)),
            1 => Some(PmlTarget::TableCell { table: a as usize, cell: b as usize }),
            _ => None,
        }
    }
}

/// A logical PML text position — the currency the unified `docHitTest` PML arm
/// produces and `docSelectionRects` / `docSetSelection` / `docExtractRange`
/// consume (via the wire `PmlSelection`). `byte`
/// indexes the typed text of the target's paragraph, snapped to a char
/// boundary at consumption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PmlPos {
    pub(crate) slide: usize,
    pub(crate) target: PmlTarget,
    pub(crate) para: usize,
    pub(crate) byte: usize,
}

/// A stored PML text selection (`Copy`, lives in a `Cell` on the Viewer beside
/// the WML/SML selections). Clamped to ONE `target` on ONE `slide`. The
/// range is normalized `start <= end` at set time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PmlSelection {
    pub(crate) slide: usize,
    pub(crate) target: PmlTarget,
    pub(crate) start_para: usize,
    pub(crate) start_byte: usize,
    pub(crate) end_para: usize,
    pub(crate) end_byte: usize,
}

impl PmlSelection {
    /// True when the selection is a collapsed caret (paints nothing).
    fn is_collapsed(&self) -> bool {
        self.start_para == self.end_para && self.start_byte == self.end_byte
    }

    /// Which bytes of `text`, the paragraph `n`, it covers, `None` if it has nothing to do with
    /// that paragraph. A stored position can be inside a letter when a slide was loaded anew:
    /// it takes in the whole of it.
    fn bytes_of(&self, n: usize, text: &str) -> Option<Range<usize>> {
        if !(self.start_para..=self.end_para).contains(&n) {
            return None;
        }
        let mut from = if n == self.start_para { self.start_byte.min(text.len()) } else { 0 };
        let mut to = if n == self.end_para { self.end_byte.min(text.len()) } else { text.len() };
        while !text.is_char_boundary(from) {
            from -= 1;
        }
        while !text.is_char_boundary(to) {
            to += 1;
        }
        Some(from..to.max(from))
    }
}

// ─── Text-box geometry for a target ─────────────────────────────────────────

/// The paragraphs of `target`, where they are laid, and where they land then: the text of
/// a shape turns, and that of a cell can stand on its end. `None` if there is no such target
/// or it has no text.
fn target_text(page: &SlidePage, target: PmlTarget) -> Option<(&[BodyParagraph], &Room, Mat)> {
    let (paragraphs, room, turn) = match target {
        PmlTarget::Shape(at) => match page.objects.get(at)? {
            SlideObject::Shape(shape) => (&shape.paragraphs, &shape.room, shape.text_transform),
            _ => return None,
        },
        PmlTarget::TableCell { table, cell } => match page.objects.get(table)? {
            SlideObject::Table(table) => table.cells.get(cell).map(|cell| (&cell.paragraphs, &cell.room, cell.turn))?,
            _ => return None,
        },
    };
    (!paragraphs.is_empty()).then_some((paragraphs, room, turn))
}

/// The same in the lines that the paint draws.
fn laid_text<'a>(page: &'a SlidePage, target: PmlTarget, fonts: &FontCache) -> Option<(Laid<'a>, Mat)> {
    let (paragraphs, room, turn) = target_text(page, target)?;
    Some((lay(paragraphs, room, fonts), turn))
}

/// True when `(x, y)` lies inside a box.
fn in_box(bx: (f64, f64, f64, f64), x: f64, y: f64) -> bool {
    x >= bx.0 && x < bx.0 + bx.2 && y >= bx.1 && y < bx.1 + bx.3
}

/// The link of the words at a point of the slide, in the text of `target`.
pub(crate) fn link_at(page: &SlidePage, target: PmlTarget, (x, y): (f64, f64), font_cache: &FontCache) -> Option<Rc<str>> {
    let (laid, turn) = laid_text(page, target, font_cache)?;
    let (x, y) = turn.inverse().apply(x, y);
    laid.links().into_iter().find(|(words, _)| in_box(*words, x, y)).map(|(_, link)| link)
}

// ─── Hit-test (text) ────────────────────────────────────────────────────────

/// PML text hit-test. When `clamp` is `Some(target)` the point is
/// resolved WITHIN that target regardless of where it lands (the drag-clamp — a
/// drag started in a shape stays in it). When `clamp` is `None` it is the text that
/// lies on top there ([`on_top`]). Returns `None` when no text target is hit
/// (a bare click on empty slide background — the plugin then clears).
pub(crate) fn hit_test(
    page: &SlidePage,
    slide: usize,
    x: f64,
    y: f64,
    clamp: Option<PmlTarget>,
    font_cache: &FontCache,
) -> Option<PmlPos> {
    let target = match clamp {
        Some(t) => t,
        None => match on_top(page, x, y)? {
            OnTop::Text(target) => target,
            OnTop::Picture(_) => return None,
        },
    };
    // The text is laid upright: resolve the point where it lies on the
    // upright text.
    let (laid, turn) = laid_text(page, target, font_cache)?;
    let (para, byte) = laid.byte_at(turn.inverse().apply(x, y), font_cache);
    Some(PmlPos { slide, target, para, byte })
}

/// What a click can take hold of on a slide.
enum OnTop<'a> {
    Text(PmlTarget),
    Picture(&'a SlidePicture),
}

/// What lies on top at the point `(x, y)`, each object as it is drawn, turned or not.
///
/// A text is there where its lines are, which can be outside of its box. The rest of its box
/// is there only over what nothing else is on: an empty part of a text box does not take a
/// click from the picture under it. A shape that is filled covers what lies under it, and so
/// does a chart, while one with only an outline, and a line, cover nothing.
fn on_top(page: &SlidePage, x: f64, y: f64) -> Option<OnTop<'_>> {
    let mut boxed = None;
    for (at, object) in page.objects.iter().enumerate().rev() {
        let (target, is_inside, is_on_text, is_filled) = match object {
            SlideObject::Picture(pic) if pic.transform().contains(pic.frame(), x, y) => return Some(OnTop::Picture(pic)),
            SlideObject::Chart(chart) if chart.transform.contains(chart.frame(), x, y) => break,
            SlideObject::Shape(shape) => {
                let is_on_text = !shape.paragraphs.is_empty() && shape.text_transform.contains(shape.covers, x, y);
                let target = (!shape.paragraphs.is_empty()).then_some(PmlTarget::Shape(at));
                (target, shape.transform.contains(shape.frame(), x, y), is_on_text, shape.paint.fill.is_some())
            }
            SlideObject::Table(table) => {
                let Some(cell) = table.cell_at(x, y) else { continue };
                let on_it = &table.cells[cell];
                let has_text = !on_it.paragraphs.is_empty();
                (has_text.then_some(PmlTarget::TableCell { table: at, cell }), true, has_text && on_it.turn.contains(on_it.covers, x, y), on_it.fill.is_some() || table.behind.fill.is_some())
            }
            _ => continue,
        };
        if is_on_text {
            return target.map(OnTop::Text);
        }
        if is_inside {
            boxed = boxed.or(target);
            if is_filled {
                break;
            }
        }
    }
    boxed.map(OnTop::Text)
}

// ─── Selection rects ────────────────────────────────────────────────────────

/// The highlight rects of a stored selection on the slide (page-absolute px):
/// each the upright box its highlight covers once the target's text turns,
/// which is the highlight itself when the text does not turn.
pub(crate) fn selection_rects(
    page: &SlidePage,
    sel: &PmlSelection,
    font_cache: &FontCache,
) -> Vec<SelRect> {
    let Some((rects, turn)) = upright_selection_rects(page, sel, font_cache) else { return Vec::new() };
    rects
        .into_iter()
        .map(|r| {
            let (x, y, w, h) = turn.bounds((r.x, r.y, r.w, r.h));
            SelRect { x, y, w, h }
        })
        .collect()
}

/// The highlight rects of a stored selection, one for each line that it covers something of,
/// on the text as it is laid upright (page-absolute px before the text turns), and how the
/// text turns. A collapsed selection yields no rects (byte-identical no-op).
fn upright_selection_rects(page: &SlidePage, sel: &PmlSelection, font_cache: &FontCache) -> Option<(Vec<SelRect>, Mat)> {
    let (laid, turn) = laid_text(page, sel.target, font_cache).filter(|_| !sel.is_collapsed())?;
    let covered = laid.paragraphs.iter().enumerate().filter_map(|(n, p)| Some((n, sel.bytes_of(n, &p.of.text())?)));
    let boxes = covered.flat_map(|(n, bytes)| laid.boxes(n, &bytes, font_cache));
    Some((boxes.map(|(x, y, w, h)| SelRect { x, y, w, h }).collect(), turn))
}

// ─── Extraction (reuses the shared engine::fragment::DocFragment) ───────────

/// Map a PML paragraph alignment to the `DocFragment` alignment token the shared
/// TS flavors consume (`left`/`center`/`right`/`both`/`distribute`).
fn align_str(a: ParaAlign) -> String {
    match a {
        ParaAlign::Left => "left",
        ParaAlign::Center => "center",
        ParaAlign::Right => "right",
        ParaAlign::Justify => "both",
        ParaAlign::Distribute | ParaAlign::DistributeLetters => "distribute",
    }
    .to_string()
}

/// `text` of `run` as it is copied: as it was typed, a line break as `\n`.
fn frag_run(run: &BodyRun, text: &str) -> FragRun {
    FragRun {
        text: text.replace(BREAK, "\n"),
        bold: run.bold,
        italic: run.italic,
        underline: ["none", "single", "double"][usize::from(run.lines_under.min(2))],
        strike: run.lines_through == 1,
        double_strike: run.lines_through > 1,
        font_family: run.family.clone(),
        font_size_pt: run.line_pt,
        color: run.color.clone(),
        // Any colour can be a mark here; `FragRun::highlight` is one of the names of Word.
        run_shading: run.mark.clone(),
        vert_align: match run.rise {
            rise if rise > 0.0 => "superscript",
            rise if rise < 0.0 => "subscript",
            _ => "baseline",
        },
        link: run.link.clone(),
        ..FragRun::neutral()
    }
}

/// The bullet or the number of `p`, as it is copied with its first letter.
fn frag_list(p: &BodyParagraph) -> Option<FragList> {
    let bullet = p.bullet.as_deref()?;
    let ordered = bullet.number.is_some();
    let (value, fmt) = bullet.number.unwrap_or((0, "bullet"));
    let level = bullet.level as i64;
    // The lists of a slide have no ids: one of bullets and one of numbers are two.
    Some(FragList { ordered, num_id: ordered.into(), level, value: value.into(), fmt: fmt.to_string(), marker: bullet.run.shown() })
}

/// All of `p`, as it is copied.
pub(super) fn whole_paragraph(p: &BodyParagraph) -> FragPara {
    let runs = p.runs.iter().filter(|run| !run.text.is_empty()).map(|run| frag_run(run, &run.text)).collect();
    FragPara { runs, alignment: align_str(p.align), dir: "ltr", list: frag_list(p) }
}

/// Extract the LOGICAL-order `DocFragment` for a stored selection over its
/// target (one shape/cell). Each covered paragraph becomes a
/// `Block::Para` with the runs that are covered of it. A blank covered
/// paragraph emits a runs-empty `FragPara`. Reuses the shared `DocFragment`
/// (NO PML-specific text serializer), so text/plain + text/html are shared.
pub(crate) fn extract_range(page: &SlidePage, sel: &PmlSelection) -> DocFragment {
    let paragraphs = target_text(page, sel.target).map(|(paragraphs, ..)| paragraphs).unwrap_or_default();
    let copied = paragraphs.iter().enumerate().filter_map(|(n, p)| {
        let covered = sel.bytes_of(n, &p.text())?;
        let mut at = 0;
        let runs = p.runs.iter().filter_map(|run| {
            let (from, to) = (covered.start.max(at) - at, covered.end.min(at + run.text.len()).saturating_sub(at));
            at += run.text.len();
            (from < to).then(|| frag_run(run, &run.text[from..to]))
        });
        let runs: Vec<FragRun> = runs.collect();
        let list = frag_list(p).filter(|_| covered.start == 0 && !runs.is_empty());
        Some(Block::Para(FragPara { runs, alignment: align_str(p.align), dir: if p.is_rtl { "rtl" } else { "ltr" }, list }))
    });
    DocFragment { blocks: copied.collect() }
}

// ─── Object (picture) hit-test + outline ────────────────────────────────────

/// A picture object hit: the slide-namespaced image key + its page-absolute
/// box, the upright box the picture covers, turned or not.
pub(crate) struct PmlObjectHit {
    pub(crate) key: String,
    /// Which of the pictures of the slide with this `key` it is, the one that is drawn first
    /// being 0.
    pub(crate) index: usize,
    pub(crate) rect: SelRect,
}

/// The pictures of `page` with the image `key`, as they are drawn.
fn pictures<'a>(page: &'a SlidePage, key: &'a str) -> impl Iterator<Item = &'a SlidePicture> {
    page.objects.iter().filter_map(move |object| match object {
        SlideObject::Picture(pic) if pic.image_key == key => Some(&**pic),
        _ => None,
    })
}

/// The picture that lies on top at `(x, y)` ([`on_top`]). `None` when no picture is hit.
pub(crate) fn hit_test_object(page: &SlidePage, x: f64, y: f64) -> Option<PmlObjectHit> {
    let OnTop::Picture(pic) = on_top(page, x, y)? else { return None };
    let (x, y, w, h) = pic.transform().bounds(pic.frame());
    let index = pictures(page, &pic.image_key).take_while(|other| !std::ptr::eq(*other, pic)).count();
    Some(PmlObjectHit { key: pic.image_key.clone(), index, rect: SelRect { x, y, w, h } })
}

/// How the picture that a hit names by its `key` and `index` looks on the slide ([`as_shown`]).
pub(crate) fn picture_as_shown(page: &SlidePage, key: &str, index: usize) -> Option<(DisplayList, (f64, f64))> {
    let pic = pictures(page, key).nth(index)?;
    as_shown(key, pic.frame(), pic.transform(), pic.style.as_deref())
}

// ─── Additive paint passes (fire only when a selection is set) ───────────────

const SELECTION_FILL_ALPHA: f64 = 0.30;
const SELECTION_FILL_COLOR: &str = "#3B82F6";
const OBJECT_OUTLINE_COLOR: &str = "#3B82F6";
const OBJECT_OUTLINE_WIDTH_PX: f64 = 2.0;

/// The PML text selection highlight — a translucent blue fill over the covered
/// glyphs, mirroring the WML/search additive pass, turned with the target's
/// text. Fires ONLY when the selection
/// belongs to THIS slide AND covers a range (collapsed ⇒ zero rects ⇒
/// byte-identical no-op). Painted through the `Painter`, like the PML search
/// highlight.
pub(crate) fn paint_selection_pass(
    p: &dyn Painter,
    page: &SlidePage,
    slide: usize,
    sel: Option<&PmlSelection>,
    font_cache: &FontCache,
) {
    let Some(sel) = sel else { return };
    if sel.slide != slide {
        return;
    }
    let Some((rects, turn)) = upright_selection_rects(page, sel, font_cache).filter(|(rects, _)| !rects.is_empty()) else { return };
    p.save();
    p.set_global_alpha(SELECTION_FILL_ALPHA);
    p.set_fill_style_str(SELECTION_FILL_COLOR);
    let _ = turn.paint(p, || {
        for r in &rects {
            p.fill_rect(r.x, r.y, r.w, r.h);
        }
        Ok(())
    });
    p.restore();
}

/// The selected-picture OUTLINE (read-only focus ring, no handles). Fires only
/// when a picture is selected on THIS slide; an unknown/off-slide key strokes
/// nothing (byte-identical no-op).
pub(crate) fn paint_object_outline_pass(
    p: &dyn Painter,
    page: &SlidePage,
    slide: usize,
    selected: Option<&(usize, String)>,
) {
    let Some((sel_slide, key)) = selected else { return };
    if *sel_slide != slide {
        return;
    }
    // Every placement of `key` on this slide (a picture reused under several
    // placements outlines each), stroked on its frame, turned with it.
    let pictures = page.objects.iter().filter_map(|object| match object {
        SlideObject::Picture(pic) if pic.image_key == *key => Some(pic),
        _ => None,
    });
    let mut pictures = pictures.peekable();
    if pictures.peek().is_none() {
        return;
    }
    p.save();
    p.set_stroke_style_str(OBJECT_OUTLINE_COLOR);
    p.set_line_width(OBJECT_OUTLINE_WIDTH_PX);
    for pic in pictures {
        let (x, y, w, h) = pic.frame();
        let _ = pic.transform().paint(p, pic.frame(), || {
            p.stroke_rect(x, y, w, h);
            Ok(())
        });
    }
    p.restore();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fonts::FontCache;
    use crate::pml::PmlRenderer;

    // A one-slide deck with a title ("Hello Title") + a two-bullet body.
    fn minimal_page() -> (SlidePage, FontCache) {
        let renderer = PmlRenderer::from_pptx(crate::pml::tests::minimal_pptx())
            .expect("minimal pptx must load");
        let fc = FontCache::new();
        let pages = renderer.build_pages_for_test(&fc);
        (pages.into_iter().next().expect("one page"), fc)
    }

    fn shape_with_text<'a>(page: &'a SlidePage, needle: &str) -> (usize, &'a super::super::shape::SlideShape) {
        page.shapes()
            .into_iter()
            .enumerate()
            .find(|(_, s)| s.paragraphs.iter().flat_map(|p| &p.runs).any(|r| r.text.contains(needle)))
            .expect("shape with needle")
    }

    #[test]
    fn hit_inside_a_shape_resolves_that_shape() {
        let (page, fc) = minimal_page();
        let (si, sh) = shape_with_text(&page, "Hello Title");
        // A point comfortably inside the title box.
        let hit = hit_test(&page, 0, sh.x + 20.0, sh.y + sh.h / 2.0, None, &fc)
            .expect("a text hit inside the title");
        assert_eq!(hit.target, PmlTarget::Shape(si));
        assert_eq!(hit.slide, 0);
    }

    #[test]
    fn hit_on_empty_background_is_none() {
        let (page, fc) = minimal_page();
        // Far outside every shape box (slides are ~960×540 px; go well past).
        assert!(hit_test(&page, 0, page.width + 500.0, page.height + 500.0, None, &fc).is_none());
    }

    #[test]
    fn drag_clamps_to_the_anchor_target() {
        let (page, fc) = minimal_page();
        let (si, sh) = shape_with_text(&page, "Hello Title");
        let clamp = Some(PmlTarget::Shape(si));
        // A point FAR below/right of the title still resolves within the title
        // (clamped), never escaping into the body shape below it.
        let hit = hit_test(&page, 0, sh.x + 5000.0, sh.y + 5000.0, clamp, &fc)
            .expect("clamped hit");
        assert_eq!(hit.target, PmlTarget::Shape(si));
        // Clamped to the end of the title text.
        assert!(hit.byte > 0, "a far drag lands past the first byte");
    }

    #[test]
    fn full_paragraph_rects_and_extract_round_trip() {
        let (page, fc) = minimal_page();
        let (si, sh) = shape_with_text(&page, "Hello Title");
        // Select the whole first paragraph of the title: byte 0 .. logical end.
        let end_byte = sh.paragraphs[0].text().len();
        assert!(end_byte > 0);
        let sel = PmlSelection {
            slide: 0,
            target: PmlTarget::Shape(si),
            start_para: 0,
            start_byte: 0,
            end_para: 0,
            end_byte,
        };
        let rects = selection_rects(&page, &sel, &fc);
        assert!(!rects.is_empty(), "a covered paragraph paints ≥1 rect");
        // The rect band sits inside the shape box.
        assert!(rects[0].y >= sh.y - 1.0);
        // Extraction yields the text of the paragraph.
        let frag = extract_range(&page, &sel);
        let text: String = frag
            .blocks
            .iter()
            .flat_map(|b| match b {
                Block::Para(p) => p.runs.iter().map(|r| r.text.clone()).collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        assert!(text.contains("Hello Title"), "extract yields the title text, got {text:?}");
    }

    #[test]
    fn collapsed_selection_paints_nothing() {
        let (page, fc) = minimal_page();
        let (si, _) = shape_with_text(&page, "Hello Title");
        let sel = PmlSelection {
            slide: 0,
            target: PmlTarget::Shape(si),
            start_para: 0,
            start_byte: 3,
            end_para: 0,
            end_byte: 3,
        };
        assert!(selection_rects(&page, &sel, &fc).is_empty());
    }

    #[test]
    fn partial_range_extracts_only_covered_bytes() {
        let (page, _) = minimal_page();
        let (si, _) = shape_with_text(&page, "Hello Title");
        // "Hello Title" — bytes 0..5 = "Hello".
        let sel = PmlSelection {
            slide: 0,
            target: PmlTarget::Shape(si),
            start_para: 0,
            start_byte: 0,
            end_para: 0,
            end_byte: 5,
        };
        let frag = extract_range(&page, &sel);
        let text: String = frag
            .blocks
            .iter()
            .flat_map(|b| match b {
                Block::Para(p) => p.runs.iter().map(|r| r.text.clone()).collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(text, "Hello");
    }

    #[test]
    fn wire_round_trips_targets() {
        for t in [PmlTarget::Shape(3), PmlTarget::TableCell { table: 1, cell: 4 }] {
            let (k, a, b) = t.to_wire();
            assert_eq!(PmlTarget::from_wire(k, a, b), Some(t));
        }
        assert_eq!(PmlTarget::from_wire(9, 0, 0), None);
    }
}
