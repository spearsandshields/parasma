//! Line breaking & measurement (§17.3.1 paragraph layout — the UAX#14 line
//! breaker + glyph measurement half). Verbatim relocation from `lib.rs`:
//! the run→item collection state machine (`collect_items` with its complex-
//! field/tracked-change/hyperlink/bookmark handling), the shared line types
//! (`Item`/`LineSegment`/`LayoutLine`), and the line packer (`pack_lines`,
//! `justify`). Tab-stop *resolution* (`ResolvedTabStops`) and paragraph
//! layout (`layout_paragraph`) deliberately STAY in `lib.rs` for now (they go
//! to `wml/paragraph.rs` in a later round); this module imports
//! `ResolvedTabStops`/`TabAlignment`/`TabLeader` via `crate::`. The float-aware
//! packer (`pack_lines_around_floats`) lives in the sibling `wml/float.rs`,
//! which imports `Item`/`LineSegment` from here via `crate::`.
//! `bidi_reorder_line` is imported from `wml::bidi`.
//!
//! Purity is enforced by the oracle snapshot tests — their geometry hashes
//! must not drift on a pure move.

use std::borrow::Borrow;
use std::rc::Rc;

use smallvec::SmallVec;
use wasm_bindgen::JsValue;

use ooxml_wml::ext::{DrawingExt, RunExt, StyleContext};
use ooxml_wml::types::RunContent;

use crate::engine::fonts::{
    font_metrics, font_slot_class, parts_between, resolve_font_slot, script_face, text_has_complex,
    FaceCache, FontCache, FontSlot, LoadedFont, ShapedRun, ThemeFonts, DEFAULT_FONT_PT,
};
use crate::engine::images::PictureStyle;
use crate::engine::link::link_target;
use crate::engine::transform::{Transform, Xywh};
use crate::engine::paint::{RunStyle, Underline, VertAlign};
use crate::engine::units::{emu_to_px, pt_to_px};
use crate::engine::vml::VmlRule;
use crate::wml::bidi::{bidi_reorder_line, Explicits};
use crate::engine::geom::Insets;
use crate::wml::drawing::{
    extract_drawing_shape, BoxContent, ExtractedTextBox, Room,
    drawing_is_hidden, is_layout_control, own_picture_rel_ids, parse_anchor, picture_style, TextBoxFrame,
};
use crate::wml::float::WrappedLine;
use crate::wml::float_resolve::Anchor;
use crate::wml::kashida::{self, Join};
use crate::wml::math::{Display, MathBox, Rank};
use crate::wml::notes::{NoteKind, NoteRef};
use crate::wml::content_walk::{self, Revision, Visit};
use crate::wml::page::{AnchoredImageLayout, PagedTableRow, PlacedStory, PositionedTextBox, StoryFloats};
use crate::wml::render::FitToText;
use crate::wml::select::floor_char_boundary;
use crate::wml::paragraph::{AbsoluteTab, LineAlign};
use crate::wml::symbol_font::SymbolFont;
use crate::wml::word_faces;
use crate::{
    collect_char_style_rprs, collect_paragraph_style_rprs, field, PagedLine,
    ResolvedTabStops, TabAlignment, TabLeader, FIELD_DATES,
    HYPERLINK_RELS,
};

#[derive(Clone)]
pub(crate) struct TabInfo {
    // Retained alongside `leader`; the align is resolved upstream into the
    // packed tab X, so the per-item copy is currently unread.
    #[allow(dead_code)]
    alignment: TabAlignment,
    pub(crate) leader: TabLeader,
    /// Set for an absolute position tab, which ignores the tab stops.
    pub(crate) absolute: Option<AbsoluteTab>,
}

/// A floating text box, or a Word shape, group or canvas drawn as one, as its
/// paragraph collects it, before it is placed.
pub(crate) struct AnchoredTextBoxInfo {
    /// What it holds, `None` for a shape with no text of its own.
    pub(crate) raw: Option<BoxContent>,
    pub(crate) anchor: Anchor,
    pub(crate) frame: TextBoxFrame,
}

impl AnchoredTextBoxInfo {
    /// This box drawn with its frame's top-left at `(x, y)`, holding its
    /// content as laid out box-local (`wml::render::layout_text_box`).
    pub(crate) fn placed(&self, content: PlacedStory, x: f64, y: f64) -> PositionedTextBox {
        PositionedTextBox {
            lines: content.lines,
            rows: content.rows,
            floats: content.floats,
            x,
            y,
            width_px: self.anchor.width_px,
            height_px: self.anchor.height_px,
            behind_text: self.anchor.behind_text,
            frame: self.frame.clone(),
        }
    }
}

pub(crate) struct AnchoredImageInfo {
    pub(crate) rel_id: String,
    pub(crate) anchor: Anchor,
    pub(crate) style: Option<Box<PictureStyle>>,
}

impl AnchoredImageInfo {
    /// This picture drawn with its frame's top-left at `(x, y)`, anchored in
    /// the body paragraph `anchor_para` (`None` outside the body).
    pub(crate) fn placed(&self, x: f64, y: f64, anchor_para: Option<u32>) -> AnchoredImageLayout {
        AnchoredImageLayout {
            rel_id: self.rel_id.clone(),
            x,
            y,
            width_px: self.anchor.width_px,
            height_px: self.anchor.height_px,
            behind_text: self.anchor.behind_text,
            anchor_para,
            style: self.style.clone(),
        }
    }
}

/// One run queued for the item-emit pass: the run plus its (field tag, hyperlink
/// target, text override, check box, tracked-change tag, open-comment-id
/// snapshot) context (§17.16 fields / §17.13.4 comments). Named fields close the
/// tuple hazard: the two adjacent `Option<String>` slots (`link` vs
/// `text_override`) were position-swappable and silently miscarry if crossed.
#[derive(Clone)]
struct RunEntry<'a> {
    run: &'a ooxml_wml::types::Run,
    field: Option<FieldCode>,
    link: Option<Rc<str>>,
    text_override: Option<String>,
    /// A check box shown in place of the run's text, which is then empty
    /// (`FieldFrame::show`).
    check_box: Option<field::CheckBox>,
    /// Its tracked insertion or deletion (§17.13.5), in its author's colour.
    track_change: Option<(Revision, &'static str)>,
    comment_ids: CommentIds,
    /// The run sits in a table-of-contents entry: a hyperlink to a `_Toc`
    /// bookmark, as Word's TOC field writes them.
    toc_entry: bool,
    /// The `w:dir` and `w:bdo` elements around the run.
    explicit: Explicits,
}

/// A queued paragraph-content atom, in document order: either a text run
/// (`RunEntry`) or the item of an OMML atom seated between runs by its parser child
/// position (see the interleave in `collect_items`). Math-free paragraphs
/// produce only `Run` variants, so the emit stream is byte-identical.
enum Pending<'a> {
    Run(RunEntry<'a>),
    Math(Box<Item>),
}

impl<'a> RunEntry<'a> {
    /// A plain queued run carrying only its comment-range snapshot; the five
    /// field/link/override/check-box/track-change slots default to `None`. Each
    /// call site then sets just the one slot it needs via struct-update syntax.
    fn new(run: &'a ooxml_wml::types::Run, comment_ids: CommentIds) -> Self {
        RunEntry {
            run,
            field: None,
            link: None,
            text_override: None,
            check_box: None,
            track_change: None,
            comment_ids,
            toc_entry: false,
            explicit: Explicits::default(),
        }
    }
}

/// `collect_items` output: (items, anchored images, anchored text boxes,
/// footnote ids, endnote ids) — one paragraph's shaped content stream.
type CollectedItems = (
    Vec<Item>,
    Vec<AnchoredImageInfo>,
    Vec<AnchoredTextBoxInfo>,
    Vec<i64>,
    Vec<i64>,
);

/// The most items of a paragraph, and bytes of its text, that are laid out. It is
/// laid out as a whole, so the memory is not looked at in between. This is 700
/// pages of words; a novel has fewer.
const MAX_PARAGRAPH_ITEMS: usize = 1 << 19;
const MAX_PARAGRAPH_TEXT: usize = 1 << 22;

/// Whether a paragraph ends with `items`, whatever comes after them.
fn ends_with(items: &[Item]) -> bool {
    let ends = items.len() >= MAX_PARAGRAPH_ITEMS;
    if ends {
        crate::memory::leave_out();
    }
    ends
}

/// Walk a paragraph's runs, find UAX #14 break opportunities, emit
/// break-bounded items with measured widths. Known limits: a token with no
/// break opportunity overflows the line; see also the ⚠️ gotcha about terminal
/// Mandatory markers. A text box that fits its text is sized by `fit` as its
/// run is read.
pub(crate) fn collect_items(
    font_cache: &FontCache,
    paragraph: &ooxml_wml::types::Paragraph,
    style_ctx: &StyleContext,
    theme_fonts: &ThemeFonts,
    table_style_rprs: &[&ooxml_wml::types::RunProperties],
    fit: Option<FitToText>,
) -> Result<CollectedItems, JsValue> {
    let mut items = Vec::new();
    // Running byte offset into the paragraph LOGICAL text.
    // Advanced ONLY by the text-bearing pushes (the split `'\t'` synthesized
    // item and each UAX#14 segment), in emit = logical order. Every other push
    // (image/chart/textbox/footnote-ref/endnote-ref/page-break/bookmark) stamps
    // `CHAR_START_SENTINEL` and leaves the cursor untouched, so following text
    // items keep contiguous logical offsets.
    let mut byte_cursor: u32 = 0;
    let mut anchored_images = Vec::new();
    let mut anchored_text_boxes: Vec<AnchoredTextBoxInfo> = Vec::new();
    let mut footnote_ids: Vec<i64> = Vec::new();
    let mut endnote_ids: Vec<i64> = Vec::new();
    // The references that bring their own mark, and the item that writes it.
    let mut custom_marks: Vec<(NoteRef, usize)> = Vec::new();
    // Shaping scope — one built `rustybuzz::Face` per (font, paragraph) instead of one
    // per shaped segment. Scoped to this call, so it cannot outlive the
    // `font_cache` borrow its keys are addresses into (see `FaceCache`).
    let faces = FaceCache::new();
    let para_style_rprs = collect_paragraph_style_rprs(paragraph, style_ctx);

    // (run, page-field tag, link target, text override, tracked-change tag,
    // open-comment-id snapshot). link target: Some("url:…"|"anchor:…") for
    // hyperlink runs (also drives hyperlink styling); None otherwise. The last
    // element is the set of comment ranges open at this run's document position
    // — snapshotted during the content walk so the item-emit pass can
    // stamp `Item::comment_ids` without re-deriving range membership.
    let mut runs_to_process: Vec<Pending> = Vec::new();
    let doc_dates = FIELD_DATES.with(|d| d.get());
    // Complex-field state machine (§17.16.18). Complex fields span multiple
    // runs: fldChar(begin) → instrText… → fldChar(separate) → result runs →
    // fldChar(end). A stack handles nested fields. Marker and instruction runs
    // never render; the first result run of a field the engine evaluates
    // shows its value (`FieldFrame::show`): a page field (PAGE, NUMPAGES,
    // SECTION, SECTIONPAGES) tagged with its FieldCode for render-time
    // substitution, a date, a drop-down's entry or a check box. Its further
    // result runs are suppressed. A running head (STYLEREF) is settled at its
    // end mark (`show_running_head`). Unrecognized fields pass their cached
    // result text through unchanged.
    // Bookmark names declared in this paragraph (internal-link anchor targets).
    // Anchored at paragraph-first-line granularity (see Item::bookmark).
    let mut para_bookmarks: Vec<String> = Vec::new();
    // Comment ranges open at the layout cursor, seeded from the cross-paragraph
    // carrier so a range opened in an earlier paragraph is still active here
    // (§17.13.4 ranges span paragraphs). Mutated in document order by
    // `commentRangeStart`/`End` below and snapshotted onto each run; written
    // back to the thread-local at the end so the NEXT paragraph inherits it.
    let mut open_comments: CommentIds = OPEN_COMMENT_IDS.with(|c| c.borrow().iter().copied().collect());
    let snapshot = |open: &CommentIds| -> CommentIds { open.clone() };
    let mut field_stack: Vec<FieldFrame> = Vec::new();
    // The simple field whose document-field value has been emitted, so its
    // further runs are dropped, unless it is a running head whose stored
    // result is kept.
    let mut simple_field_done: Option<*const ooxml_wml::types::CTSimpleField> = None;
    let mut simple_field_kept = false;
    let mut links = LastLink::default();

    // ── OMML math interleave (§22.1) ──────────────────────────────────────────
    // Math atoms live in `paragraph.extra_children` as PositionedNodes keyed by
    // the parser's paragraph-child index (`child_idx`): it increments once for a
    // leading `w:pPr`, once per `paragraph_content` element AND once per
    // extra-child, stamping the math node's `.position`. To seat an atom between
    // the runs it fell between in document order we reconstruct each content
    // item's own `child_idx` by free-slot assignment (skipping the pPr slot and
    // every extra-child slot) — NOT the naive content-only ordinal, which
    // mis-seats by +1 whenever a pPr is present (the common case). Math-free
    // paragraphs have empty `extra_children` → zero atoms → byte-identical stream.
    let mut math_items: std::collections::VecDeque<(usize, Item)> =
        std::collections::VecDeque::new();
    let mut content_child_idx: Vec<usize> = Vec::new();
    let format = |run: &ooxml_wml::types::Run| {
        RunStyle::from_resolved(run, style_ctx, &para_style_rprs, table_style_rprs, font_cache, theme_fonts)
    };
    let math_formatting = (!paragraph.extra_children.is_empty())
        .then(|| crate::wml::math::Formatting::new(font_cache, &format));
    if let Some(formatting) = &math_formatting {
        let collected = crate::wml::math::collect_paragraph_math(paragraph, formatting);
        if !collected.is_empty() {
            math_items = collected.into();
            let extra_positions: std::collections::BTreeSet<usize> =
                paragraph.extra_children.iter().map(|c| c.position).collect();
            let has_ppr = paragraph.p_pr.is_some();
            let n_content = paragraph.paragraph_content.len();
            content_child_idx.reserve(n_content);
            let mut child = 0usize;
            let mut ppr_pending = has_ppr;
            while content_child_idx.len() < n_content {
                if extra_positions.contains(&child) {
                    child += 1;
                    continue;
                }
                if ppr_pending {
                    ppr_pending = false;
                    child += 1;
                    continue;
                }
                content_child_idx.push(child);
                child += 1;
            }
        }
    }

    for (pc_ord, content) in paragraph.paragraph_content.iter().enumerate() {
        // Drain any math atom seated BEFORE this content item (its parser
        // position precedes this content's reconstructed child index). Runs of a
        // multi-run content (hyperlink) share one child_idx, so the drain before
        // the first is idempotent for the rest.
        if !math_items.is_empty() {
            let limit = content_child_idx[pc_ord];
            while math_items.front().is_some_and(|(pos, _)| *pos < limit) {
                let (_, item) = math_items.pop_front().unwrap();
                runs_to_process.push(Pending::Math(Box::new(item)));
            }
        }
        // Every run and marker at any depth inside this item, with the
        // context its wrappers give it (hyperlink, simple field, tracked
        // change): see `wml::content_walk`.
        content_walk::walk_one(content, content_walk::Context::default(), &mut |visit, ctx| match visit {
            Visit::BookmarkStart(b) => {
                if !b.name.is_empty() && b.name != "_GoBack" {
                    para_bookmarks.push(b.name.clone());
                }
            }
            // Comment range start (§17.13.4.4). Stamp a synthetic scroll anchor
            // (`comment_anchor_name(id)`) onto this paragraph's first line via the
            // existing bookmark machinery, so `comments()` can resolve each
            // range's start to a `{page, y}` with the `bookmark_position`
            // pattern. It also OPENS the range here: its id joins the open set,
            // so every subsequent run on this and following paragraphs is
            // stamped with it until the matching `commentRangeEnd`.
            Visit::CommentRangeStart(id) => {
                para_bookmarks.push(comment_anchor_name(id));
                // A start with no end anchors the comment as a point: an
                // open range would shade the rest of the document.
                if comment_range_has(id, true) && open_comments.len() < MAX_OPEN_COMMENTS && !open_comments.contains(&id) {
                    open_comments.push(id);
                }
            }
            // Comment range end (§17.13.4.3) closes the range: drop its id from
            // the open set so following runs are no longer stamped with it.
            Visit::CommentRangeEnd(id) => {
                open_comments.retain(|open| *open != id);
                // An end with no start is where the comment is anchored.
                if !comment_range_has(id, false) {
                    para_bookmarks.push(comment_anchor_name(id));
                }
            }
            Visit::Run(_) if runs_to_process.len() >= MAX_PARAGRAPH_ITEMS => crate::memory::leave_out(),
            Visit::Run(r) => {
                // A comment with no range at all is anchored at its reference
                // mark (a point comment).
                for rc in &r.run_content {
                    if let RunContent::CommentReference(c) = rc {
                        if !comment_range_has(c.id, false) && !comment_range_has(c.id, true) {
                            para_bookmarks.push(comment_anchor_name(c.id));
                        }
                    }
                }
                // Hyperlink target (external URL through its relationship, or
                // internal anchor), carried on each run so the placement pass
                // can emit clickable rects. Tracked insertions and deletions
                // (§17.13.5) render with redline styling.
                let entry = RunEntry {
                    link: ctx.hyperlink.and_then(|h| links.get(h, || hyperlink_target(h))),
                    toc_entry: ctx
                        .hyperlink
                        .and_then(|h| h.anchor.as_deref())
                        .is_some_and(|a| a.starts_with("_Toc")),
                    track_change: ctx.revision.map(|(kind, author)| (kind, author_color(author))),
                    explicit: ctx.explicit,
                    ..RunEntry::new(r, snapshot(&open_comments))
                };
                // Simple field (§17.16.19): a page-dependent field keeps its
                // first run, tagged; a document field's value replaces the
                // first run's text; either way the rest are dropped. A
                // running head keeps all its runs when they already read as
                // its text, as `show_running_head` does.
                if let Some(fld) = ctx.simple_field {
                    let instr = field::simple_instr(fld);
                    let entry = RunEntry {
                        link: links.get(fld, || field::link_target(instr).and_then(link_of_field)).or(entry.link),
                        ..entry
                    };
                    let field = resolve_field_code(instr);
                    if let Some(code) = field {
                        if simple_field_done != Some(fld as *const _) {
                            simple_field_done = Some(fld as *const _);
                            let text_override = page_field_text(code);
                            runs_to_process.push(Pending::Run(RunEntry { field, text_override, ..entry }));
                        }
                    } else if let Some(v) = field::resolve_doc_field(instr, &doc_dates) {
                        if simple_field_done != Some(fld as *const _) {
                            simple_field_done = Some(fld as *const _);
                            runs_to_process.push(Pending::Run(RunEntry { text_override: Some(v), ..entry }));
                        }
                    } else if let Some(text) =
                        crate::wml::running_head::field_text(instr, style_ctx).filter(|_| !field::locked(fld.fld_lock.as_deref()))
                    {
                        if simple_field_done != Some(fld as *const _) {
                            simple_field_done = Some(fld as *const _);
                            let stored: String = content_walk::runs_in(&fld.paragraph_content, ctx)
                                .into_iter()
                                .map(|(run, c)| stored_text(run, matches!(c.revision, Some((Revision::Deleted, _))), font_cache))
                                .collect();
                            simple_field_kept = stored == text;
                            let text_override = (!simple_field_kept).then_some(text);
                            runs_to_process.push(Pending::Run(RunEntry { text_override, ..entry }));
                        } else if simple_field_kept {
                            runs_to_process.push(Pending::Run(entry));
                        }
                    } else {
                        runs_to_process.push(Pending::Run(entry));
                    }
                    return;
                }
                // Field characters and instruction text drive the complex-
                // field state machine (§17.16.18) and never render. They are
                // read in order within the run: generators (python-docx's page
                // number recipe) put begin, the instruction and end in one run.
                // Declared: ordinary text sharing a run with field characters
                // is dropped, as is instruction text outside any field.
                use ooxml_wml::types::STFldCharType;
                if r.run_content.iter().any(|rc| matches!(rc, RunContent::FldChar(_) | RunContent::InstrText(_))) {
                    for rc in &r.run_content {
                        match rc {
                            RunContent::FldChar(fc) => match fc.fld_char_type {
                                STFldCharType::Begin => field_stack.push(FieldFrame {
                                    locked: field::locked(fc.fld_lock.as_deref()),
                                    form: fc.ff_data.as_deref(),
                                    in_code: field_stack.last().is_some_and(|around| !around.is_in_result()),
                                    ..FieldFrame::default()
                                }),
                                STFldCharType::Separate => {
                                    if let Some(frame) = field_stack.last_mut() {
                                        frame.resolve(&doc_dates, style_ctx);
                                        frame.in_result = true;
                                        frame.result_start = runs_to_process.len();
                                    }
                                }
                                STFldCharType::End => {
                                    let Some(mut frame) = field_stack.pop() else { continue };
                                    if !frame.in_result {
                                        frame.resolve(&doc_dates, style_ctx);
                                        frame.result_start = runs_to_process.len();
                                    }
                                    // A live or document field with no stored
                                    // result still shows its value, in the
                                    // end mark's formatting.
                                    let visible = field_stack.last().is_none_or(FieldFrame::is_in_result);
                                    if let Some(text) = frame.running_head.take() {
                                        if visible {
                                            let mark = RunEntry { link: frame.link.clone().or(entry.link.clone()), ..entry.clone() };
                                            show_running_head(&mut runs_to_process, frame.result_start, text, mark, font_cache);
                                        }
                                    } else if visible && !frame.emitted {
                                        let mark = RunEntry { link: frame.link.clone().or(entry.link.clone()), ..entry.clone() };
                                        runs_to_process.extend(frame.show(mark).map(Pending::Run));
                                    }
                                }
                            },
                            RunContent::InstrText(t) => {
                                if let Some(frame) = field_stack.last_mut().filter(|f| !f.in_result) {
                                    frame.instr.push_str(t.text.as_deref().unwrap_or(""));
                                }
                            }
                            _ => {}
                        }
                    }
                    return;
                }
                // Ordinary run: plain text, or a field's result region. A run
                // inside any enclosing field's instruction (a nested field's
                // result is part of the outer field's code) is not shown.
                if let Some(frame) = field_stack.last_mut() {
                    if !frame.is_in_result() {
                        return;
                    }
                    let entry = RunEntry { link: frame.link.clone().or(entry.link), ..entry };
                    if frame.shown.is_some() {
                        if !frame.emitted {
                            frame.emitted = true;
                            runs_to_process.extend(frame.show(entry).map(Pending::Run));
                        }
                    } else {
                        runs_to_process.push(Pending::Run(entry));
                    }
                    return;
                }
                runs_to_process.push(Pending::Run(entry));
            }
        });
    }

    // Trailing math atoms (position at/after the last content child, or a
    // math-only paragraph) — emit in document order after every run.
    while let Some((_, item)) = math_items.pop_front() {
        runs_to_process.push(Pending::Math(Box::new(item)));
    }

    // Carry any still-open comment ranges to the next paragraph (a range whose
    // `commentRangeEnd` is in a later paragraph stays open). Single-threaded
    // WASM, so the thread-local is the natural cross-call carrier.
    OPEN_COMMENT_IDS.with(|c| {
        let mut b = c.borrow_mut();
        b.clear();
        b.extend(open_comments.iter().copied());
    });

    // How much text the first `counted` items have.
    let (mut text_before, mut counted) = (0, 0);
    for pending in &runs_to_process {
        if ends_with(&items) {
            break;
        }
        let entry = match pending {
            Pending::Run(e) => e,
            Pending::Math(item) => {
                items.push((**item).clone());
                continue;
            }
        };
        let RunEntry {
            run,
            field: field_code,
            link,
            text_override,
            check_box,
            track_change,
            comment_ids: run_comment_ids,
            toc_entry,
            explicit,
        } = entry;
        // Deleted runs store their text in <w:delText>. In All-Markup view that
        // text must still render (struck through), so it counts for deletions.
        let deleted = matches!(track_change, Some((Revision::Deleted, _)));
        let has_text = match text_override {
            Some(t) => !t.is_empty(),
            None => RunText::any_in(run, deleted),
        };
        let drawings = run.drawings();

        let has_legacy = run.run_content.iter().any(|rc| matches!(rc, RunContent::Pict(_) | RunContent::Object(_)));
        let has_note_mark = run.run_content.iter().any(|rc| matches!(rc,
            RunContent::FootnoteReference(_) | RunContent::EndnoteReference(_)
            | RunContent::FootnoteRef(_) | RunContent::EndnoteRef(_)
            | RunContent::Separator(_) | RunContent::ContinuationSeparator(_)));
        let has_content = has_text || !drawings.is_empty() || has_legacy || has_note_mark || check_box.is_some();
        if !has_content {
            continue;
        }

        // Index where this run's items begin; used to stamp the link target
        // onto every item produced for a hyperlink run (see end of loop body).
        let link_start = items.len();

        // WORD-BEHAVIOR: Word's TOC entries carry the Hyperlink character style,
        // yet Word draws them in their TOC paragraph style, not blue and
        // underlined (checked against a Word-rendered PDF of a Word-written
        // TOC). The style is dropped for runs in a TOC entry.
        let unstyled;
        let style_run = if *toc_entry && names_hyperlink_style(run, style_ctx) {
            let mut r = (*run).clone();
            if let Some(rpr) = r.r_pr.as_mut() {
                rpr.run_style = None;
            }
            unstyled = r;
            &unstyled
        } else {
            *run
        };
        let mut style = RunStyle::from_resolved(style_run, style_ctx, &para_style_rprs, table_style_rprs, font_cache, theme_fonts);
        // A hyperlink adds no formatting of its own (§17.16.22): its runs look
        // as their properties say, normally through the Hyperlink character
        // style.
        //
        // WORD-BEHAVIOR: a run naming the Hyperlink style that the document does
        // not define gets Word's built-in one, the theme's hyperlink colour and
        // a single underline. Not in a TOC entry (see `style_run` above).
        if !*toc_entry && names_undefined_style(run, style_ctx, "Hyperlink") {
            if style.auto_color {
                style.auto_color = false;
                style.color = theme_fonts
                    .scheme_color("hlink")
                    .map_or_else(|| "#0563C1".to_owned(), |hex| format!("#{}", hex.trim_start_matches('#')));
            }
            if style.underline == Underline::None {
                style.underline = Underline::Single;
            }
        }
        // Tracked-change redline styling (§17.13.5): insertion → author color
        // + underline; deletion → author color + strikethrough. "All Markup".
        match track_change {
            Some((Revision::Inserted, color)) => {
                style.color = (*color).to_owned();
                style.auto_color = false;
                if style.underline == Underline::None {
                    style.underline = Underline::Single;
                }
            }
            Some((Revision::Deleted, color)) => {
                style.color = (*color).to_owned();
                style.auto_color = false;
                style.strikethrough = true;
            }
            None => {}
        }

        if style.vanish {
            continue;
        }

        if style.small_caps {
            style.font_pt -= 2.0_f64.max(0.0);
        }
        let style = Rc::new(style);
        // The styles its words have: the run's in the face and with the features
        // that each is set with.
        let mut word_styles: Vec<Rc<RunStyle>> = Vec::new();

        let font = font_cache.resolve(
            &style.family,
            if style.bold { 700 } else { 400 },
            style.italic,
        );

        // A check box stands where its field's text would.
        if let Some(check_box) = check_box {
            items.push(Item::check_box(&style, *check_box));
        }

        let caps = style.all_caps || style.small_caps;
        let run_text = match text_override {
            Some(t) => RunText::plain(t, caps),
            None => {
                let symbol_font = crate::declared_ascii_family(
                    run, &collect_char_style_rprs(run, style_ctx), &para_style_rprs,
                    table_style_rprs, style_ctx, theme_fonts,
                )
                .and_then(|f| SymbolFont::from_family(&f));
                RunText::of(run, deleted, symbol_font, caps, font_cache)
            }
        };
        let text = &run_text.text[..floor_char_boundary(&run_text.text, MAX_PARAGRAPH_TEXT.saturating_sub(byte_cursor as usize))];
        if text.len() < run_text.text.len() {
            crate::memory::leave_out();
        }
        let tab_chunks: Vec<&str> = text.split('\t').collect();
        let mut chunk_base = 0;
        for (chunk_idx, chunk) in tab_chunks.iter().enumerate() {
            if ends_with(&items) {
                break;
            }
            if chunk_idx > 0 {
                chunk_base += 1; // the '\t' between this chunk and the last
            }
            let base = chunk_base;
            chunk_base += chunk.len();
            if chunk_idx > 0 {
                let ptab = run_text.ptabs.binary_search_by_key(&(base - 1), |(at, ..)| *at).ok().map(|at| &run_text.ptabs[at]);
                items.push(Item {
                    text: "\t".to_string(),
                    style: style.clone(),
                    tab: Some(TabInfo {
                        alignment: TabAlignment::Left,
                        leader: ptab.map_or(TabLeader::None, |(_, _, leader)| *leader),
                        absolute: ptab.map(|(_, tab, _)| *tab),
                    }),
                    // The synthesized tab is one logical byte ('\t') of the
                    // paragraph text (it was split out of `text` at a '\t').
                    char_start: byte_cursor,
                    char_len: 1,
                    ..Default::default()
                });
                byte_cursor += 1;
            }

            if chunk.is_empty() {
                continue;
            }

            let mut last_emit_idx = 0;
            for (idx, raw_mandatory) in run_text.breaks(chunk, base) {
                if ends_with(&items) {
                    break;
                }
                let segment = &chunk[last_emit_idx..idx];
                let hard_break = match segment.chars().last() {
                    _ if !raw_mandatory => BreakAfter::Allowed,
                    Some('\n' | '\r') => BreakAfter::Mandatory,
                    Some(PAGE_BREAK_CHAR) => BreakAfter::PageBreak,
                    Some(COLUMN_BREAK_CHAR) => BreakAfter::ColumnBreak,
                    _ => BreakAfter::Allowed,
                };

                // Emit an item at EVERY Unicode line-break opportunity (UAX #14),
                // not only whitespace ones — OOXML defers line breaking to the
                // Unicode algorithm. Previously a token only became breakable at a
                // space, so a hyphenated word ("Post-Vacancy") or unspaced CJK run
                // was one unbreakable item that overran its column. Each item keeps
                // break_after=Allowed, so the packer may wrap between them; justify
                // is unaffected (it only stretches trailing-whitespace items).
                if segment.is_empty() {
                    continue;
                }

                let visible: String = segment.chars().filter(|c| !is_layout_control(*c)).collect();
                // §17.3.2.26: choose this segment's font slot from its first
                // strongly-classified char (EastAsia/ComplexScript), defaulting
                // to the run's ascii/default family; every char of a run marked
                // `cs` or `rtl` is ComplexScript. Re-resolve the face only when
                // the slot differs — pure-Latin runs reuse `font` for free.
                let seg_slot = visible.chars()
                    .map(|c| resolve_font_slot(font_slot_class(c), style.run_is_complex))
                    .find(|s| matches!(s, FontSlot::EastAsia | FontSlot::ComplexScript))
                    .unwrap_or(FontSlot::Ascii);
                // A re-encoded symbol character draws in the face its span
                // names, whatever its slot (§17.3.3.30: a sym ignores rFonts).
                let face = run_text.face_at(base + last_emit_idx);
                let mut seg_family: &str = match (face, seg_slot) {
                    (Some(f), _) => &f.family,
                    (None, FontSlot::EastAsia) => &style.family_east_asia,
                    (None, FontSlot::ComplexScript) => &style.family_complex,
                    (None, _) => &style.family,
                };
                let weight = if style.bold { 700 } else { 400 };
                let mut seg_font = if seg_family == style.family {
                    font
                } else {
                    font_cache.resolve(seg_family, weight, style.italic)
                };
                // A character the face has no glyph for sets the segment in a
                // face that has it, when that is loaded. A Hebrew or Arabic
                // letter takes the script's bundled face (see `script_face`);
                // a digit, sign or punctuation mark of its blocks takes that
                // face alone, below, and leaves the rest in the slot's.
                // In a complex-script segment with no letter of such a script
                // a Latin or other ASCII- or High ANSI-class character takes
                // the run's own face, the one it has in an unmarked run.
                // Declared: the spec names no face for a character the slot's
                // face lacks.
                let (slot_family, run_family) = (seg_family, &style.family);
                let lacks = |c: char| !seg_font.is_some_and(|f| faces.has_glyph(f, c));
                let is_complex = text_has_complex(&visible);
                let letters = visible.chars().filter(|c| c.is_alphabetic());
                let mut letters = letters.filter_map(|c| Some((c, script_face(c)?)));
                let fallback = match letters.find(|&(c, _)| lacks(c)) {
                    Some((_, family)) => Some(family),
                    None if seg_slot == FontSlot::ComplexScript && !is_complex => visible
                        .chars()
                        .any(|c| matches!(font_slot_class(c), FontSlot::Ascii | FontSlot::HighAnsi) && lacks(c))
                        .then_some(run_family.as_str()),
                    None => None,
                }
                .filter(|&family| face.is_none() && font_cache.has_family(family));
                if let Some(family) = fallback {
                    seg_family = family;
                    seg_font = font_cache.resolve(family, weight, style.italic);
                }
                let mut set = |text: &str, family: &str, font| {
                    let glyph_features = style.glyph_features.for_text(text);
                    let base_metrics = face.is_some_and(|f| f.base_metrics);
                    let known = word_styles.iter().find(|known| {
                        known.family == family
                            && known.glyph_features == glyph_features
                            && known.line_metrics_family.is_some() == base_metrics
                    });
                    let mut style = known.cloned().unwrap_or_else(|| {
                        let word_style = Rc::new(RunStyle {
                            family: family.to_owned(),
                            glyph_features,
                            line_metrics_family: base_metrics.then(|| run_family.clone()),
                            ..RunStyle::clone(&style)
                        });
                        word_styles.push(word_style.clone());
                        word_style
                    });
                    let (width, content_width, shaped) =
                        measure_text_in(font, text, &mut style, &faces);
                    Item {
                        text: text.to_owned(),
                        style,
                        width,
                        content_width,
                        shaped,
                        field: *field_code,
                        ..Default::default()
                    }
                };
                let mut parts = vec![set(&visible, seg_family, seg_font)];
                // A word with complex-script characters that no one face sets
                // takes a face for each part, and no line ends between them.
                // Declared: any other word stays whole, its width estimated,
                // and so does a field's, which is written again as one item.
                if parts[0].shaped.is_none() && is_complex && face.is_none() && field_code.is_none()
                {
                    let font_of = |family: &str| font_cache.resolve(family, weight, style.italic);
                    let sets = |family: &str, text: &str| {
                        let loaded = family == slot_family || font_cache.has_family(family);
                        let features = style.glyph_features.for_text(text);
                        loaded
                            && font_of(family).is_some_and(|f| {
                                faces.shape_with(text, f, style.font_pt, features).is_some()
                            })
                    };
                    parts = word_faces::parts_by_face(
                        &visible,
                        [seg_family, slot_family, run_family],
                        sets,
                    )
                    .into_iter()
                    .map(|(part, family)| set(&visible[part], family, font_of(family)))
                    .collect();
                }
                // The break that ends the segment is its last part's. A page
                // or column break is not paragraph text: it splits the run but
                // stays out of the item's text and byte span, as the text-less
                // break item it replaced did.
                let line_break =
                    segment[visible.len()..].trim_end_matches([PAGE_BREAK_CHAR, COLUMN_BREAK_CHAR]);
                for part in &mut parts {
                    part.break_after = BreakAfter::Never;
                }
                if let Some(last) = parts.last_mut() {
                    last.text.push_str(line_break);
                    last.break_after = hard_break;
                }
                for mut part in parts {
                    // Logical span = this part's OWN byte length at stamp
                    // time (robust to later PAGE/NUMPAGES mutation).
                    part.char_len = part.text.len() as u32;
                    if part.char_len > 0 {
                        part.char_start = byte_cursor;
                    }
                    byte_cursor += part.char_len;
                    items.push(part);
                }
                last_emit_idx = idx;
            }
        }

        // Declared: of a run that mixes the two, the drawings come after the
        // text, unless it begins with one.
        let before = match run.run_content.first() {
            Some(RunContent::Drawing(_) | RunContent::Pict(_) | RunContent::Object(_)) => link_start,
            _ => items.len(),
        };
        text_before += items[counted..before].iter().map(Item::span).sum::<usize>();
        counted = before;
        for drawing in drawings.iter().filter(|d| !drawing_is_hidden(d)) {
            let anchored = crate::wml::drawing::is_anchored(drawing);
            let extent = |missing| drawing.extent_emu().map_or(missing, |(cx, cy)| (emu_to_px(cx), emu_to_px(cy)));
            // Word shapes, a text box or not, groups and canvases.
            let shape = extract_drawing_shape(drawing, theme_fonts, fit);
            // What it draws as itself: its pictures and its chart under its
            // namespaced key. One that draws none of these and no shape still
            // takes its room, under a key that names no picture
            // (`drawing::UNDRAWN_KEY`).
            let mut pictures = Vec::new();
            for rel_id in own_picture_rel_ids(drawing, anchored) {
                pictures.push((rel_id.to_owned(), extent((200.0, 150.0)), picture_style(drawing, theme_fonts)));
            }
            for rel_id in crate::wml::drawing::own_chart_rel_ids(drawing) {
                pictures.push((format!("chart::{rel_id}"), extent((400.0, 300.0)), None));
            }
            if pictures.is_empty() && shape.is_none() {
                pictures.push((crate::wml::drawing::UNDRAWN_KEY.to_owned(), extent((0.0, 0.0)), None));
            }
            for (rel_id, (width_px, height_px), picture) in pictures {
                let turn = Transform::of_style(picture.as_deref());
                if anchored {
                    let anchor = Anchor { text_after: text_before, ..parse_anchor(drawing, (width_px, height_px), turn) };
                    anchored_images.push(AnchoredImageInfo { rel_id, anchor, style: picture });
                } else {
                    let room = Room::of(drawing, (width_px, height_px), turn);
                    items.push(Item {
                        image: Some(Box::new(ImageItem { rel_id, width_px, height_px, room, style: picture, list_marker: false })),
                        ..Item::drawing(&style, (width_px, height_px), room)
                    });
                }
            }

            // A shape is placed, wrapped and set in the line as a text box
            // whose content may be absent.
            if let Some(etb) = shape {
                if anchored {
                    let anchor = Anchor { text_after: text_before, ..parse_anchor(drawing, etb.size, etb.frame.transform) };
                    anchored_text_boxes.push(AnchoredTextBoxInfo { raw: etb.content, anchor, frame: etb.frame });
                } else {
                    let room = Room::of(drawing, etb.size, etb.frame.transform);
                    items.push(Item::text_box(&style, etb, room));
                }
            }
        }

        // Legacy drawings (`w:pict`, `w:object`): text boxes, shapes, groups,
        // pictures, rules and the room of shapes not drawn yet, floating where their
        // style places them, or set in the line (`wml::vml`). VML gives a
        // drawing no room beyond its frame.
        for (drawn, anchor) in run.run_content.iter().filter_map(|rc| crate::wml::vml::legacy_drawing(rc, fit)) {
            use crate::wml::vml::Legacy;
            let anchor = anchor.map(|anchor| Anchor { text_after: text_before, ..anchor });
            match (drawn, anchor) {
                (Legacy::Shape(etb), Some(anchor)) => {
                    anchored_text_boxes.push(AnchoredTextBoxInfo { raw: etb.content, anchor, frame: etb.frame });
                }
                (Legacy::Shape(etb), None) => items.push(Item::text_box(&style, *etb, Room::default())),
                (Legacy::Rule { shape, rule }, _) => items.push(Item::rule(&style, *shape, rule)),
                (Legacy::Picture { rel_id, style: picture, .. }, Some(anchor)) => {
                    anchored_images.push(AnchoredImageInfo { rel_id, anchor, style: picture });
                }
                (Legacy::Picture { rel_id, size: (width_px, height_px), style: picture }, None) => {
                    let room = Room::default();
                    items.push(Item {
                        image: Some(Box::new(ImageItem { rel_id, width_px, height_px, room, style: picture, list_marker: false })),
                        ..Item::drawing(&style, (width_px, height_px), room)
                    });
                }
            }
        }

        // Note references and marks (§17.11): a reference in the text, and
        // the note's own mark (`footnoteRef`) when laying out that note, write
        // the note's number from the document-wide numbering (`wml::notes`),
        // in the run's own formatting. The built-in reference style is
        // superscript, so a run that sets no vertical alignment is raised.
        // A custom-mark reference writes nothing: the document supplies it, and
        // the text that does carries the note. What a separator note holds
        // beside its text is a rule.
        for rc in &run.run_content {
            use crate::wml::notes;
            let (kind, id, text) = match rc {
                RunContent::FootnoteReference(r) => {
                    footnote_ids.push(r.id);
                    (NoteKind::Foot, Some(r.id), notes::mark(NoteKind::Foot, r.id))
                }
                RunContent::EndnoteReference(r) => {
                    endnote_ids.push(r.id);
                    (NoteKind::End, Some(r.id), notes::mark(NoteKind::End, r.id))
                }
                RunContent::FootnoteRef(_) => (NoteKind::Foot, None, notes::own_mark(NoteKind::Foot)),
                RunContent::EndnoteRef(_) => (NoteKind::End, None, notes::own_mark(NoteKind::End)),
                RunContent::Separator(_) | RunContent::ContinuationSeparator(_) => {
                    items.push(Item::note_rule(&style, matches!(rc, RunContent::ContinuationSeparator(_))));
                    continue;
                }
                _ => continue,
            };
            let Some(text) = text else {
                if let Some(id) = id {
                    // Its own run's text, or the item after it.
                    custom_marks.push(((kind, id), items.len() - usize::from(items.len() > link_start)));
                }
                continue;
            };
            let mut mark_style = style.clone();
            if mark_style.vert_align == VertAlign::Baseline {
                let raised = Rc::make_mut(&mut mark_style);
                raised.vert_align = VertAlign::Superscript;
                raised.font_pt *= crate::engine::paint::SCRIPT_SCALE;
            }
            let (width, content_width, shaped) =
                measure_item_text(&text, &mut mark_style, font_cache, &faces);
            items.push(Item {
                text,
                style: mark_style,
                width,
                content_width,
                shaped,
                // Not born of paragraph text — sentinel.
                ..Default::default()
            });
            if let (Some(id), Some(item)) = (id, items.last_mut()) {
                item.set_note((kind, id));
            }
        }

        // Stamp the hyperlink target onto every item produced for this run.
        if let Some(target) = link {
            for it in &mut items[link_start..] {
                it.link = Some(target.clone());
            }
        }
        // Stamp the open comment-range ids onto every item produced for this run
        // — the same post-hoc `link_start..` stamp as the hyperlink target
        // — purely additive, no width/break change, so the geometry hot loop is
        // untouched. `comment_rects` pairs/overlaps these post-layout.
        if !run_comment_ids.is_empty() {
            for it in &mut items[link_start..] {
                it.comment_ids = run_comment_ids.clone();
            }
        }
        // And what the bidi pass reads the run's text under: its direction
        // markup and its `rtl` mark (§17.3.2.30), which unlike `cs` turns its
        // neutrals right to left.
        let rtl_run = crate::resolve_run_toggle(
            &run.r_pr,
            &collect_char_style_rprs(run, style_ctx),
            &para_style_rprs,
            table_style_rprs,
            style_ctx,
            |rpr| &rpr.rtl,
        );
        for it in &mut items[link_start..] {
            it.explicit = *explicit;
            it.rtl_run = rtl_run;
        }
    }

    for (note, at) in custom_marks {
        let at = at.min(items.len().saturating_sub(1));
        if let Some(item) = items.get_mut(at).filter(|item| item.char_start != CHAR_START_SENTINEL && item.note().is_none()) {
            item.set_note(note);
        }
    }

    if let Some(formatting) = &math_formatting {
        items.extend(items.last().and_then(|last| crate::wml::math::line_after(last, formatting)));
    }

    // What came before each floating object is known; what comes after it is now.
    let text: usize = items.iter().map(Item::span).sum();
    for anchor in anchored_images.iter_mut().map(|i| &mut i.anchor).chain(anchored_text_boxes.iter_mut().map(|t| &mut t.anchor)) {
        anchor.text_after = text - anchor.text_after;
    }

    // Anchor the paragraph's bookmark(s) to its first line. The first item
    // carries the first bookmark; extras (and the empty-paragraph case) get
    // zero-width marker items prepended at the paragraph start, so every anchor
    // name still resolves to a scroll position on the paragraph's first line.
    // They have the style of the text after them, as the first item gives a
    // list number its own.
    let mut names = para_bookmarks.into_iter();
    if let Some(first) = items.first_mut() {
        first.bookmark = names.next();
    }
    let style = items.first().map(|first| first.style.clone()).unwrap_or_default();
    // Bookmark anchor markers — sentinels.
    let anchors: Vec<Item> = names.rev().map(|name| Item { bookmark: Some(name), style: style.clone(), ..Default::default() }).collect();
    items.splice(0..0, anchors);

    Ok((items, anchored_images, anchored_text_boxes, footnote_ids, endnote_ids))
}

// ─── East Asian refinement toggles ──────────────────────────────────────────

/// The paragraph's East Asian refinement toggles, resolved through the pPr →
/// style-chain → docDefaults cascade in `ParagraphLayout::from_resolved`.
/// Every toggle DEFAULTS TRUE when never specified: autoSpaceDE §17.3.1.2 /
/// autoSpaceDN §17.3.1.3 ("assumed to be true"), kinsoku §17.3.1.16, wordWrap
/// §17.3.1.45. FLOORED siblings (deliberate): overflowPunct §17.3.1.21 (see
/// the pack_lines fit test), topLinePunct §17.3.1.43, adjustRightInd §17.3.1.1,
/// custom kinsoku tables §17.15.1.58/.59 + strictFirstAndLastChars §17.15.1.82
/// (default UAX#14 tables only — a settings.xml table would SUPERSEDE the
/// defaults, not extend them). Base-RTL paragraphs: the autospace pad rides the
/// LOGICAL-left item's width through the UAX#9 L2 reorder, so the visual gap
/// side is unverified against Word — deferred with the existing bidi
/// follow-ons (RTL indent-swap, float-path bidi).
#[derive(Clone, Copy)]
pub(crate) struct EaToggles {
    pub(crate) auto_space_de: bool,
    pub(crate) auto_space_dn: bool,
    pub(crate) kinsoku: bool,
    pub(crate) word_wrap: bool,
}

impl EaToggles {
    /// Whether the paragraph allows a line break between `before` and `after`
    /// whatever UAX #14 says, because it turned a rule off: anywhere with
    /// wordWrap off, between two East Asian characters with kinsoku off. See
    /// `apply_east_asian_refinements` for both, and for the clusters no break
    /// divides.
    fn allow_break(self, before: char, after: char) -> bool {
        if self.word_wrap && self.kinsoku {
            return false;
        }
        let slots = [font_slot_class(before), font_slot_class(after)];
        let in_cluster = slots.contains(&FontSlot::ComplexScript) || is_combining_mark(after);
        !in_cluster && (!self.word_wrap || (!self.kinsoku && slots == [FontSlot::EastAsia; 2]))
    }
}

impl Default for EaToggles {
    fn default() -> Self {
        Self { auto_space_de: true, auto_space_dn: true, kinsoku: true, word_wrap: true }
    }
}

/// WORD-BEHAVIOR: ECMA §17.3.1.2/.3 define only the toggle (default true); the
/// gap magnitude is not specified. Word renders ~1/8 em (JLREQ prefers 1/4 em;
/// Word does not follow it). Single named const so recalibration is one line.
const AUTOSPACE_EM_FRACTION: f64 = 0.125;

/// A text item the East Asian post-pass may split or pad: born in `collect_items`
/// with a real byte span, carrying no object payload.
fn is_ea_plain_text(item: &Item) -> bool {
    item.image.is_none()
        && item.tab.is_none()
        && item.field.is_none()
        && item.text_box.is_none()
        && item.footnote_id.is_none()
        && item.endnote_id.is_none()
        && item.char_start != CHAR_START_SENTINEL
        && !item.text.is_empty()
}

/// autoSpaceDE "Latin side": explicit ASCII/Latin-ext/Greek/Cyrillic letter
/// ranges. Deliberately NOT "slot ∈ {Ascii, HighAnsi}": `font_slot_class`
/// classifies Arabic/Hebrew via the ComplexScript/Ascii route (and HighAnsi is
/// a catch-all), so a slot-based predicate would wrongly autospace EA↔Arabic
/// pairs — Word does not.
fn is_autospace_latin(c: char) -> bool {
    c.is_alphabetic()
        && matches!(c as u32,
            0x0041..=0x005A | 0x0061..=0x007A          // ASCII letters
            | 0x00C0..=0x024F                           // Latin-1 sup + Latin ext A/B
            | 0x1E00..=0x1EFF                           // Latin extended additional
            | 0x2C60..=0x2C7F                           // Latin extended C
            | 0xA720..=0xA7FF                           // Latin extended D
            | 0xAB30..=0xAB6F                           // Latin extended E
            | 0x0370..=0x03FF                           // Greek
            | 0x1F00..=0x1FFF                           // Greek extended (polytonic)
            | 0x0400..=0x04FF)                          // Cyrillic
}

/// autoSpaceDE/DN "East Asian side": an EA-slot LETTER. `is_alphabetic`
/// excludes CJK punctuation (。、「」 — Word does not autospace punctuation)
/// and full-width digits (which set solid with CJK).
fn is_autospace_ea(c: char) -> bool {
    is_east_asian(c) && c.is_alphabetic()
}

/// A character of the East Asian blocks, a letter or not.
fn is_east_asian(c: char) -> bool {
    font_slot_class(c) == FontSlot::EastAsia
}

/// Combining mark (common blocks): a char that must stay attached to its base —
/// never a split point for the kinsoku-off/wordWrap-off cuts. Covers the
/// combining-diacritical blocks, Cyrillic combining, kana voicing marks
/// (U+3099/309A — EA-slot, so the both-EA kinsoku cut would otherwise detach
/// them), variation selectors, and half marks. Complex-script combining marks
/// (Arabic harakat, Indic matras) are already excluded wholesale by the
/// ComplexScript slot guard at the cut site.
fn is_combining_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F          // combining diacritical marks
        | 0x0483..=0x0489        // Cyrillic combining
        | 0x1AB0..=0x1AFF        // combining diacritical marks extended
        | 0x1DC0..=0x1DFF        // combining diacritical marks supplement
        | 0x20D0..=0x20FF        // combining marks for symbols
        | 0x3099..=0x309A        // kana voicing marks (combining)
        | 0xFE00..=0xFE0F        // variation selectors
        | 0xFE20..=0xFE2F)       // combining half marks
}

/// East Asian post-pass over the collected items — one O(items) walk, run by
/// `layout_paragraph` immediately after `collect_items` and BEFORE the
/// selection ParaMeta capture (the splits preserve the concatenated logical
/// text and byte tiling; the autospace fold touches no text/bytes, so the
/// capture's byte basis is intact either way).
///
/// Pass order: (a) kinsoku-off / wordWrap-off splits (wordWrap-off supersedes
/// kinsoku-off), then (b) the autoSpaceDE/DN width fold. The splits only run
/// on an explicit `w:val="0"` — never on defaults — so the default path is
/// structurally a no-op for split logic, and the fold is a no-op on any
/// paragraph without an EA-letter↔Latin/digit item joint.
pub(crate) fn apply_east_asian_refinements<'f>(
    items: &mut Vec<Item>,
    ea: EaToggles,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) {
    // (a) Extra break opportunities from explicitly-disabled protections.
    //  - §17.3.1.45 wordWrap off: "break words across lines by character" —
    //    split at EVERY char boundary; the greedy packer then breaks at the
    //    exact overflowing character (no pack_lines change).
    //  - §17.3.1.16 kinsoku off: the kinsoku line-break protections are
    //    disabled — approximated as "both-neighbors-EastAsia-slot become
    //    breakable" (so 語|。 splits and 。 may start a line, per the spec's
    //    own example). Both-EA (not either-EA) avoids splitting before
    //    combining marks and leaves embedded Latin words whole; the Latin×EA-
    //    punct corner (a。) stays glued, and the EA-slot test also covers
    //    Hangul/half-width forms beyond the spec's zh/ja scope — documented
    //    deviations. Per-char shaping loses cross-char kerning —
    //    rides on the project-wide kerning floor.
    //  - NEVER cut where it would change rendering (§17.3.1.45 note: breaks
    //    must not "change the semantics or appearance of the content"): a
    //    joining-script neighbor (ComplexScript slot — Arabic/Hebrew/Indic
    //    shape across char boundaries, and per-piece re-shaping would produce
    //    isolated letterforms) or a following combining mark (must stay with
    //    its base) suppresses the cut. Word does not break inside such
    //    clusters even with wordWrap off.
    if !ea.word_wrap || !ea.kinsoku {
        let old = std::mem::take(items);
        for item in old {
            if !is_ea_plain_text(&item) {
                items.push(item);
                continue;
            }
            // Byte offsets where a new piece starts (piece 0 starts at 0).
            let mut starts: Vec<usize> = vec![0];
            let mut prev: Option<char> = None;
            for (off, c) in item.text.char_indices() {
                if prev.is_some_and(|p| ea.allow_break(p, c)) {
                    starts.push(off);
                }
                prev = Some(c);
            }
            if starts.len() == 1 {
                items.push(item);
                continue;
            }
            let n = starts.len();
            for (pi, &s) in starts.iter().enumerate() {
                let e = if pi + 1 < n { starts[pi + 1] } else { item.text.len() };
                let piece = &item.text[s..e];
                // `item.style.family` was already slot-rewritten to the EA face
                // at emit time, so the right face resolves here.
                let mut style = item.style.clone();
                let (width, content_width, shaped) =
                    measure_item_text(piece, &mut style, font_cache, faces);
                items.push(Item {
                    text: piece.to_string(),
                    style,
                    width,
                    content_width,
                    // Interior pieces become break opportunities; the last
                    // piece keeps the original flag (Mandatory/PageBreak).
                    break_after: if pi + 1 < n { BreakAfter::Allowed } else { item.break_after },
                    shaped,
                    // Inherited oracle-invisible carriers — MUST stay explicit
                    // (a dropped `link`/`comment_ids` passes the geometry pins but
                    // breaks link/comment hit-test; only the select suite catches).
                    link: item.link.clone(),
                    // The paragraph bookmark anchors at the piece that starts
                    // the original item only.
                    bookmark: if pi == 0 { item.bookmark.clone() } else { None },
                    comment_ids: item.comment_ids.clone(),
                    explicit: item.explicit,
                    rtl_run: item.rtl_run,
                    // Same stamping discipline as the collect-time emit: the
                    // piece's LOGICAL span is its own bytes at its own offset.
                    char_start: item.char_start + s as u32,
                    char_len: piece.len() as u32,
                    ..Default::default()
                });
            }
        }
        // And between two parts of a word that takes two faces.
        for i in 1..items.len() {
            let (before, after) = (&items[i - 1], &items[i]);
            let seam = before
                .text
                .chars()
                .next_back()
                .zip(after.text.chars().next());
            if before.break_after == BreakAfter::Never
                && seam.is_some_and(|(b, a)| ea.allow_break(b, a))
            {
                items[i - 1].break_after = BreakAfter::Allowed;
            }
        }
    }

    // (b) autoSpaceDE/DN width fold — NO new items, so the selection position currency
    // (char_start/char_len tiling, item count, byte_to_x glyph advances) is
    // preserved by construction. The pad is folded into the LEFT item's
    // `width` only (`content_width` untouched): exact trailing-space semantics
    // through pack_lines' fit test — the gap occupies space mid-line, is
    // unpainted when the joint lands at a line break (Word drops autospace at
    // wraps), and never forces a wrap by itself. Zero-length sentinel items
    // (bookmark/comment anchors) between an EA/Latin pair act as separators
    // and suppress the gap — a deliberate v1 floor. UAX#14 guarantees the
    // EA↔Latin/digit transitions of the default classes are item boundaries
    // (ID×AL / AL×ID / ID×NU / NU×ID are all break opportunities), so
    // item-boundary granularity is complete for them.
    if ea.auto_space_de || ea.auto_space_dn {
        for i in 0..items.len().saturating_sub(1) {
            if !is_ea_plain_text(&items[i]) || !is_ea_plain_text(&items[i + 1]) {
                continue;
            }
            let Some(l) = items[i].text.chars().next_back() else { continue };
            let Some(f) = items[i + 1].text.chars().next() else { continue };
            // An explicit space suppresses autospace — the regions are not
            // "adjoining" (§17.3.1.2). (The letter/digit predicates below also
            // reject whitespace; this guard additionally pins the "adjoining"
            // semantics against a future look-past-whitespace regression —
            // see autospace_space_suppression.)
            if l.is_whitespace() || f.is_whitespace() {
                continue;
            }
            let de = ea.auto_space_de
                && ((is_autospace_ea(l) && is_autospace_latin(f))
                    || (is_autospace_latin(l) && is_autospace_ea(f)));
            let dn = ea.auto_space_dn
                && ((is_autospace_ea(l) && f.is_ascii_digit())
                    || (l.is_ascii_digit() && is_autospace_ea(f)));
            if de || dn {
                // The gap is measured off the EA side's font size (equal to the
                // Latin side's in the single-run common case).
                let ea_pt = if is_autospace_ea(l) {
                    items[i].style.font_pt
                } else {
                    items[i + 1].style.font_pt
                };
                items[i].width += AUTOSPACE_EM_FRACTION * pt_to_px(ea_pt);
            }
        }
    }
}

/// Width of the post-decimal-tab text up to (but not including) its FIRST
/// decimal separator ('.' or ','), used to place that separator AT the tab stop
/// (§17.18.84 ST_TabJc="decimal"). `span` is the run of items following the tab,
/// in logical order, up to the next tab. The separator may sit anywhere inside
/// the span — labels/spaces before the number are counted, then the integer part
/// up to the dot. If NO separator is present the whole span width is returned, so
/// the caller right-aligns the span's END at the stop (Word's no-separator
/// fallback). Per-item partial widths come from the shaped glyph advances
/// (`cluster` = byte offset into the visible text); the no-font estimate path
/// falls back to a proportional char-count split.
fn decimal_pre_separator_width<I: Borrow<Item>>(span: &[I]) -> f64 {
    let mut acc = 0.0;
    for it in span {
        let it: &Item = it.borrow();
        // Images/tabs/boxes have no separable text; count their full width.
        let sep_byte = it.visible_text()
            .char_indices()
            .find(|&(_, c)| c == '.' || c == ',')
            .map(|(b, _)| b);
        let Some(sep_byte) = sep_byte else {
            acc += it.width;
            continue;
        };
        // Width within this item up to the separator byte.
        let before = if let Some(shaped) = &it.shaped {
            shaped.glyphs.iter()
                .filter(|g| (g.cluster as usize) < sep_byte)
                .map(|g| g.x_advance)
                .sum()
        } else {
            // No shaping (estimate path): item width was char_count * half-em;
            // split proportionally by the number of chars before the separator.
            let total_chars = it.visible_text().chars().count().max(1) as f64;
            let before_chars = it.visible_text()[..sep_byte].chars().count() as f64;
            it.width * (before_chars / total_chars)
        };
        return acc + before;
    }
    // No separator anywhere in the span → align the span's end at the stop.
    acc
}

/// How a justified line shares its slack (§17.3.1.13, §17.18.44 ST_Jc).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Fill {
    /// Between words (`both` and the kashida alignments): the space that ends
    /// each word widens.
    Words,
    /// Between words, each East Asian character one of its own
    /// ([`part_east_asian`]), and one word alone is centred (`distribute`).
    ///
    /// DEVIATION, declared: §17.18.44 has it add "an equal amount of additional
    /// character pitch" to every character. Word was seen to space no letters
    /// of a word apart, which would break an Arabic one's joins.
    Distribute,
    /// Between characters (`thaiDistribute`): every character but the line's
    /// last widens by one pitch, as seen in Word on Latin text. Declared: so
    /// it is on Thai and all other text, where the spec asks for "an
    /// optimization for Thai" and names none.
    Characters,
}

/// Stretch a line, in place, until its text is `available_width` wide, the
/// slack shared as `fill` says. Returns how far left of the line's left edge
/// its `items` then start, a negative number for a word that is centred, or
/// `None` when the line was not stretched: its text already fills (or
/// overflows) the width, or has nowhere to put the slack.
///
/// The blank that ends the line takes no part in it ([`ending_blank`]): it is
/// as wide as it was and hangs past the edge ([`hang`]), so the line's last
/// letter meets the edge as its first one does.
pub(crate) fn justify(items: &mut [Item], available_width: f64, fill: Fill) -> Option<f64> {
    let ending = ending_blank(items);
    let extra = available_width - text_width(items, &ending);
    let stretched = extra > 0.0
        && match fill {
            Fill::Words | Fill::Distribute => widen_words(items, &ending, extra, fill),
            Fill::Characters => widen_characters(items, &ending, extra),
        };
    let centred = !stretched && extra > 0.0 && fill == Fill::Distribute && is_one_word(items);
    let before = if centred { extra / 2.0 } else { 0.0 };
    (stretched || centred).then(|| hang(items, &ending) - before)
}

/// Let the space a line wraps at hang past its edge, in place, where the line
/// is not stretched, as in one that is ([`justify`]). Returns how wide the
/// line is without that blank and how much of it is past the left edge, or
/// `None` for a line of nothing but spaces, which keeps them.
///
/// Declared, not seen in Word, where it was seen to hang on justified lines.
pub(crate) fn hang_ending_blank(items: &mut [Item]) -> Option<(f64, f64)> {
    let has_text = items.iter().any(|it| !it.is_only_whitespace());
    has_text.then(|| {
        let ending = ending_blank(items);
        (text_width(items, &ending), hang(items, &ending))
    })
}

/// How wide a line is without the blank its `ending` items hold.
fn text_width(items: &[Item], ending: &[bool]) -> f64 {
    let of_text = items.iter().zip(ending);
    of_text
        .map(|(it, ends)| if *ends { it.content_width } else { it.width })
        .sum()
}

/// Whether a line in which no gap can widen is one word: not the empty line,
/// nor one with a tab or a list number, which stays at its leading edge.
///
/// Declared, not seen in Word: that edge, and that a picture is such a word.
fn is_one_word(items: &[Item]) -> bool {
    items.iter().any(|it| !it.is_only_whitespace())
        && !items
            .iter()
            .any(|it| it.tab.is_some() || it.list_number.is_some())
}

/// Which of a line's items hold the blank that ends it: the blank ones after
/// its last word, as the line reads, and that word, for the spaces after it.
/// The bidi pass has put the items in the order they are drawn, so they can
/// stand anywhere in it. A tab keeps the room up to its stop, and an inline
/// object or a list number its own.
fn ending_blank(items: &[Item]) -> Vec<bool> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| items[i].line_order);
    let mut ending = vec![false; items.len()];
    for i in order
        .into_iter()
        .rev()
        .take_while(|&i| !items[i].stands_alone())
    {
        ending[i] = true;
        if !items[i].is_only_whitespace() {
            break;
        }
    }
    ending
}

/// Let the blank that ends a line hang past the edge it stands at,
/// and return how much of it is past the left one. Where the direction of the
/// last word puts it between two words, there is no edge to hang past, and it
/// takes no room.
///
/// Declared: UAX #9 rule L1, which the bidi pass does not apply, would put
/// that blank at the line's end too.
fn hang(items: &mut [Item], ending: &[bool]) -> f64 {
    let is_text = |i: &usize| !(ending[*i] && items[*i].is_only_whitespace());
    let at = 0..items.len();
    let (Some(first), Some(last)) = (at.clone().find(is_text), at.rev().find(is_text)) else {
        return 0.0;
    };
    let mut past_left = 0.0;
    for (i, item) in items.iter_mut().enumerate().filter(|(i, _)| ending[*i]) {
        let on_left = item.spaces_on_left();
        if i < first || (i == first && on_left) {
            past_left += item.width - item.content_width;
        } else if i < last || (i == last && on_left) {
            item.close_blank();
        }
    }
    past_left
}

/// Share `extra` equally among a line's stretchable items: those that end in a
/// space (or an autospace gap); never a tab, a picture, a sentinel or one of
/// the `ending` ones, whose space ends the line. And for `Fill::Distribute`
/// those with an East Asian character on either side of their end
/// ([`east_asian_gap`]).
///
/// Declared: a space keeps its own width besides its share. In Word the gaps
/// of a line with both kinds were seen to be equal, not measured.
fn widen_words(items: &mut [Item], ending: &[bool], extra: f64, fill: Fill) -> bool {
    // Sentinel items (numbering markers, bookmark anchors) are excluded: Word
    // never stretches the marker/suffix gap on justified lines, and a decorated
    // marker legitimately carries content_width < width (the §17.9.24 clamp).
    //
    // Accepted deviation: an autoSpaceDE/DN-padded item (the §17.3.1.2/.3
    // fold in `apply_east_asian_refinements`) also satisfies
    // `width > content_width` with a non-sentinel char_start and therefore
    // becomes a justify stretch target, indistinguishable from a trailing-space
    // item — accepted over adding an Item field (every construction site would
    // change). Word can flex the autospace gap under justification anyway.
    let spaced = |it: &Item| {
        it.tab.is_none()
            && it.image.is_none()
            && it.char_start != CHAR_START_SENTINEL
            && it.width > it.content_width
    };
    let each_character = fill == Fill::Distribute;
    let widens = |i: usize| spaced(&items[i]) || (each_character && east_asian_gap(items, i));
    let gaps: Vec<bool> = (0..items.len()).map(|i| !ending[i] && widens(i)).collect();
    let gap_count = gaps.iter().filter(|gap| **gap).count();
    if gap_count == 0 {
        return false;
    }
    let per_gap = extra / gap_count as f64;
    for (item, _) in items.iter_mut().zip(gaps).filter(|(_, gap)| *gap) {
        item.width += per_gap;
        // The share is an East Asian character's own, as pitch is: its
        // highlight covers it.
        if each_character && item.text.ends_with(is_east_asian) && !item.spaces_on_left() {
            item.content_width += per_gap;
        }
    }
    true
}

/// Whether item `i` of a line and the one it reads on to, beside it, are two
/// words by one of the letters that meet, an East Asian one. A space between
/// can be there unseen: a face that is not loaded has no width for it apart.
/// Where the bidi pass has parted the two, there is no gap between them.
fn east_asian_gap(items: &[Item], i: usize) -> bool {
    let item = &items[i];
    if item.is_only_whitespace() || item.list_number.is_some() {
        return false;
    }
    let has_room = |it: &&Item| it.width > 0.0;
    let beside = if item.spaces_on_left() {
        items[..i].iter().rev().find(has_room)
    } else {
        items[i + 1..].iter().find(has_room)
    };
    beside.is_some_and(|next| {
        next.line_order >= item.line_order
            && !next.is_only_whitespace()
            && (item.text.trim_end().ends_with(is_east_asian)
                || next.text.starts_with(is_east_asian))
    })
}

/// Make each East Asian character of a distributed paragraph an item of its
/// own, as it is a word of its own there ([`Fill::Distribute`]). A line breaks
/// where it did: a word goes on from one part to the next.
///
/// Declared: seen in Word for ideographs. A punctuation mark, a kana or a
/// Hangul syllable is taken for one too: every character of the East Asian
/// blocks (`font_slot_class`).
pub(crate) fn part_east_asian(items: &mut Vec<Item>) {
    for item in std::mem::take(items) {
        let mut cuts = Vec::new();
        if item.text.contains(is_east_asian) {
            cuts = item.split_points();
            cuts.retain(|&at| {
                let (before, after) = item.text.split_at(at);
                !before.is_empty()
                    && !after.starts_with(char::is_whitespace)
                    && (before.ends_with(is_east_asian) || after.starts_with(is_east_asian))
            });
        }
        if cuts.is_empty() {
            items.push(item);
            continue;
        }
        let mut parts = item.split(&cuts);
        for part in &mut parts[..cuts.len()] {
            part.break_after = BreakAfter::Never;
        }
        items.append(&mut parts);
    }
}

/// Share `extra` among the characters of a line: one pitch after each but the
/// last, which ends the line. The spaces of the `ending` items, which end it
/// too, take none. A character is a cluster of the item's shaped run, so a
/// mark stays on its letter; the pitch widens its advance as character spacing
/// does (§17.3.2.35), so painting and selection see it.
///
/// Declared: a right-to-left run is drawn whole, so that its letters join;
/// the pitch inside one shows only as its width.
fn widen_characters(items: &mut [Item], ending: &[bool], extra: f64) -> bool {
    let takes = |it: &Item| it.tab.is_none() && it.char_start != CHAR_START_SENTINEL;
    // The bytes of an item's text that take a pitch.
    let spread = |text: &str, ends: bool| {
        if ends {
            text.trim_end().len()
        } else {
            text.len()
        }
    };
    let characters = |(it, ends): (&Item, &bool)| match &it.shaped {
        Some(run) => {
            let end = spread(&run.text, *ends) as u32;
            let clusters = run.glyphs.chunk_by(|a, b| a.cluster == b.cluster);
            clusters.filter(|glyphs| glyphs[0].cluster < end).count()
        }
        None => {
            let text = it.visible_text();
            text[..spread(&text, *ends)].chars().count()
        }
    };
    let of_text = items.iter().zip(ending).filter(|(it, _)| takes(it));
    let n: usize = of_text.map(characters).sum();
    if n < 2 {
        return false;
    }
    let pitch = extra / (n - 1) as f64;
    let mut to_widen = n - 1;
    for (item, ends) in items.iter_mut().zip(ending).filter(|(it, _)| takes(it)) {
        // The pitch after a trailing space is not the item's content.
        let (mut wide, mut content) = (0.0, 0.0);
        let mut widen = |in_words: bool| {
            if to_widen == 0 {
                return false;
            }
            to_widen -= 1;
            wide += pitch;
            if in_words {
                content += pitch;
            }
            true
        };
        if let Some(run) = &mut item.shaped {
            let words_end = run.text.trim_end().len() as u32;
            let end = spread(&run.text, *ends) as u32;
            let clusters = run.glyphs.chunk_by_mut(|a, b| a.cluster == b.cluster);
            for cluster in clusters.filter(|glyphs| glyphs[0].cluster < end) {
                if !widen(cluster[0].cluster < words_end) {
                    break;
                }
                if let Some(g) = cluster.last_mut() {
                    g.x_advance += pitch;
                }
            }
            run.total_advance += wide;
            run.is_simple = false;
        } else {
            let text = item.visible_text();
            let words_end = text.trim_end().len();
            for (at, _) in text[..spread(&text, *ends)].char_indices() {
                if !widen(at < words_end) {
                    break;
                }
            }
        }
        item.width += wide;
        item.content_width += content;
    }
    true
}

/// The lookahead a tab's alignment needs: the total advance of the run of items
/// that FOLLOW it up to the next tab or the end of the line, and the part of
/// that run preceding the first decimal separator.
///
/// Neither depends on where the tab lands, so both are computed once, before
/// packing — which is precisely what lets the resolution itself move INSIDE the
/// packing loop, where the line's true leading edge is finally known.
#[derive(Clone, Copy, Default)]
pub(crate) struct TabLookahead {
    following_width: f64,
    pre_sep: f64,
}

/// One [`TabLookahead`] per item, indexed in parallel with `items` (the entries
/// for non-tab items are unread). Returns empty when the paragraph has no tab,
/// so the overwhelmingly common case allocates nothing.
pub(crate) fn tab_lookaheads<I: Borrow<Item>>(items: &[I]) -> Vec<TabLookahead> {
    let is_tab = |it: &I| <I as Borrow<Item>>::borrow(it).tab.is_some();
    let ends_line = |it: &I| <I as Borrow<Item>>::borrow(it).break_after.ends_line();
    if !items.iter().any(is_tab) {
        return Vec::new();
    }
    items.iter().enumerate().map(|(i, it)| {
        if !is_tab(it) {
            return TabLookahead::default();
        }
        let mut end = i + 1;
        while !ends_line(&items[end - 1]) && items.get(end).is_some_and(|f| !is_tab(f)) {
            end += 1;
        }
        let span = &items[i + 1..end];
        TabLookahead {
            following_width: span.iter().map(|f| <I as Borrow<Item>>::borrow(f).width).sum(),
            pre_sep: decimal_pre_separator_width(span),
        }
    }).collect()
}

/// Resolve one tab item's advance against the stop chain and return the logical
/// x it leaves the cursor at.
///
/// `x` is the advance from the LINE's leading edge — §17.3.1.37 defines stop
/// positions in exactly that space ("the left edge for a left-to-right
/// paragraph, and the right edge for a right-to-left paragraph"), so
/// `next_stop` serves both directions unchanged; the End alignment plus the L2
/// reorder place RTL lines. Bar tabs (§17.18.84) never appear in
/// `tab_stops.custom` — they are draw-only rules, excluded upstream.
///
/// THE single spelling for both WML packers. It used to be a PRE-PASS
/// over the whole paragraph inside `pack_lines`, which had two consequences:
/// the float-aware packer could not do it at all (it re-packs against different
/// geometry, so the widths it inherited were resolved for the wrong line), and
/// the pre-pass itself reset `x` only at a mandatory/page break, never at a
/// SOFT WRAP — so a tab on line 2+ of a wrapped paragraph was measured from the
/// paragraph's start including every preceding line's advance. Resolving inside
/// the packing loop is what makes `x` line-relative, as the spec requires.
///
/// Known RTL floors: leader glyphs are not painted inside base-RTL tab gaps, and
/// explicit jc left/right (as opposed to start/end) in a base-RTL paragraph is
/// not distinguished from its logical counterpart.
pub(crate) fn resolve_tab(
    item: &mut Item, x: f64, look: TabLookahead, tab_stops: &ResolvedTabStops,
) -> f64 {
    if let Some(abs) = item.tab.as_ref().and_then(|t| t.absolute) {
        // §17.3.3.23: straight to its edge, whatever the stops; the following
        // text aligns there as the tab's alignment says.
        let back = match abs.alignment {
            TabAlignment::Right | TabAlignment::Decimal => look.following_width,
            TabAlignment::Center => look.following_width / 2.0,
            TabAlignment::Left => 0.0,
        };
        let land = abs.target(tab_stops.edges) - back;
        let width = (land - x).max(0.0);
        item.width = width;
        item.content_width = width;
        return x + width;
    }
    let (stop_pos, alignment, leader) = tab_stops.next_stop(x);
    // How far LEFT of the stop the following text must begin, per alignment.
    let back = match alignment {
        TabAlignment::Left => 0.0,
        TabAlignment::Right => look.following_width,
        TabAlignment::Center => look.following_width / 2.0,
        // §17.18.84 ST_TabJc="decimal": align the FIRST decimal separator
        // ('.'/',') of the post-tab text AT the stop. The text up to (but not
        // including) the separator ends at the stop; the separator and
        // fractional part extend right. Text with NO separator right-aligns its
        // end at the stop (Word's fallback) — `decimal_pre_separator_width`
        // returns the whole span width in that case, so this arm degenerates to
        // the Right one, which is the intended behavior.
        TabAlignment::Decimal => look.pre_sep,
    };
    let tab_width = (stop_pos - x - back).max(pt_to_px(3.0));
    item.width = tab_width;
    item.content_width = tab_width;
    item.tab = Some(TabInfo { alignment, leader, absolute: None });
    // The cursor lands where the FOLLOWING text starts, not at the stop: a
    // right/center/decimal tab pulls that text back off the stop by `back`.
    //
    // DEVIATION, pre-existing and deliberately preserved here: when the stop is
    // so close that `tab_width` hits the 3pt floor, the painted advance is the
    // floor but the LOGICAL cursor still reports `stop_pos - back`, which can be
    // behind `x + tab_width`. The next stop is then chosen from a cursor the
    // text does not actually sit at. Left as-is so this refactor carries ONE
    // behavioral change (the line-relative `x`, below) rather than two.
    stop_pos - back
}

/// The fraction of a word's TRAILING WHITESPACE the fit test charges against
/// the line, under Word's legacy line-fitter (compatibilityMode < 15).
///
/// This is the `wrapTrailSpaces` / "Word-compatible trailing blanks" behavior, a
/// Word-2007-era compat trait dropped from ECMA-376 5th ed (so the spec proper
/// defines no line-measurement here; the modern mode-15 engine and standard
/// hanging-space layout don't do it). Counting the FULL trailing space
/// over-wraps (a word with <1 space-width of slack that Word keeps); counting
/// NONE under-wraps (a word with ~0 slack that Word breaks). Half a space is
/// calibrated against Word's exact L1–L9 on calibration doc C5 (the diverging
/// word had 0.69px slack; the next kept word had 3.26px — a half-space ~2.2px
/// sits in that window) and holds every page-count fixture. The calibration is
/// recorded, with its source and confidence, in the ground-truth manifest
/// (`ground_truth.rs`, entry C5 — see `docs/calibration-ids.md` for how
/// calibration IDs are assigned).
///
/// Gated on the compat mode so non-legacy docs keep standard line breaking.
pub(crate) fn trailing_blank_reserve() -> f64 {
    if crate::legacy_layout() { 0.5 } else { 0.0 }
}

/// The fit test of a paragraph's lines, for both WML packers. It was spelled
/// twice: the float-aware packer tested `used + content_width <= avail + 1e-2`
/// and so charged NO trailing-blank reserve and granted an epsilon of slack the
/// float-free packer does not — two different answers to one question, on a
/// rule calibrated against Word.
pub(crate) struct LineFit {
    /// [`trailing_blank_reserve`], a thread-local, sampled once per paragraph.
    trail_reserve: f64,
    /// For each item whose word goes on in the next, how much further the line
    /// ends with the rest of the word on it.
    rest_of_word: Vec<Option<f64>>,
    /// The same with the rest of the word's run alone: where a word is too wide
    /// for its line, the line can end between two of its runs.
    rest_of_run: Vec<Option<f64>>,
    /// For each item that a line of an equation can end before, how much further one
    /// goes that ends at the next place as good as that or better ([`Rank`]), or with
    /// the equation.
    to_next_break: Vec<Option<f64>>,
}

impl LineFit {
    pub(crate) fn of(items: &[Item]) -> Self {
        let trail_reserve = trailing_blank_reserve();
        let rest = |goes_on: fn(BreakAfter) -> bool| {
            let mut rest = vec![None; items.len()];
            for i in (1..items.len()).rev() {
                if goes_on(items[i - 1].break_after) {
                    let next = &items[i];
                    rest[i - 1] = Some(match rest[i] {
                        Some(rest) => next.width + rest,
                        None => line_end(0.0, next, trail_reserve),
                    });
                }
            }
            rest
        };
        Self {
            trail_reserve,
            rest_of_word: rest(BreakAfter::goes_on),
            rest_of_run: rest(|b| b == BreakAfter::Never),
            to_next_break: Self::to_next_break(items),
        }
    }

    fn to_next_break(items: &[Item]) -> Vec<Option<f64>> {
        let mut to_next = vec![None; items.len()];
        // The places passed that none as good follows yet, each better than the one
        // after it: the item it is before, its rank, and where that item starts.
        let mut open: Vec<(usize, Rank, f64)> = Vec::new();
        let mut x = 0.0;
        for (i, item) in items.iter().enumerate() {
            let Some(math) = &item.math else { continue };
            let next = math.seam.as_ref().map(|seam| seam.rank);
            while let Some((from, _, start)) =
                open.pop_if(|(_, rank, _)| next.is_none_or(|next| next <= *rank))
            {
                to_next[from] = Some(x + item.content_width - start);
            }
            x += item.width;
            open.extend(next.map(|rank| (i + 1, rank, x)));
        }
        to_next
    }

    /// Whether a line that has consumed `used` px of `avail` ends before item `i`,
    /// at an operator of an equation that has more on the line than fits. An equation
    /// ends its line at the best operator, and at the last of those as good, and not
    /// always at the last that fits (measured in Word).
    fn breaks_better(&self, used: f64, i: usize, avail: f64) -> bool {
        let past = |to_next: f64| used + to_next > avail + FIT_SLACK;
        used >= avail * LEAST_BEFORE_BREAK && self.to_next_break[i].is_some_and(past)
    }

    /// Does `item`, the `i`th, go on a line (or float segment) that has
    /// consumed `used` px of `avail` and ends with `before`? The first item
    /// does always, and so does the rest of a word of one run. An equation goes
    /// on no further than the best place to break it. A word of several runs that
    /// is too wide for its line is broken between them, each line taking the runs
    /// that fit, and one that not even a line `whole` px wide holds starts beside
    /// its list number, not below it.
    pub(crate) fn takes(
        &self,
        before: Option<&Item>,
        used: f64,
        i: usize,
        item: &Item,
        avail: f64,
        whole: f64,
    ) -> bool {
        let Some(before) = before else { return true };
        if self.breaks_better(used, i, avail) {
            return false;
        }
        let after_number = before.list_number.is_some() && !self.item_fits(0.0, i, item, whole);
        let broken = before.break_after == BreakAfter::Held || after_number;
        before.break_after == BreakAfter::Never
            || self.item_fits(used, i, item, avail)
            || (broken && self.fits(&self.rest_of_run, used, i, item, avail))
    }

    /// Does `item`, the `i`th, still fit on a line (or float segment) that has
    /// already consumed `used` px of `avail`? One that starts a word set in
    /// parts, in several faces or runs, fits when the whole word does.
    ///
    /// FLOOR — overflowPunct (§17.3.1.21, default true): Word lets ONE trailing
    /// punctuation character (Latin quotes included, per the spec's own example)
    /// hang past the text extent instead of wrapping; the engine behaves as val="0"
    /// for ALL paragraphs. Honoring it means loosening this test for
    /// punct-terminated boundary words, which would move every punct-terminated
    /// boundary line in the Word-calibrated 500kB / C1 fits — revisit only with
    /// Word-side evidence of a diverging line.
    ///
    /// [`FIT_SLACK`] absorbs rounding in the summed advances and nothing more.
    ///
    /// A break with no text before it in its item (§17.3.3.1) always fits: it
    /// takes no room, and ends the line it follows however full that line is.
    #[inline]
    pub(crate) fn item_fits(&self, used: f64, i: usize, item: &Item, avail: f64) -> bool {
        self.fits(&self.rest_of_word, used, i, item, avail)
            || (item.break_after.ends_line() && item.is_only_whitespace())
    }

    /// Whether `item`, the `i`th, fits with what `rest` says goes with it.
    fn fits(&self, rest: &[Option<f64>], used: f64, i: usize, item: &Item, avail: f64) -> bool {
        let end = match rest[i] {
            Some(rest) => used + item.width + rest,
            None => line_end(used, item, self.trail_reserve),
        };
        end <= avail + FIT_SLACK
    }
}

/// Where a line that has consumed `used` px ends with `item` last on it: past
/// the item's content, and past `trail_reserve` of the blank after it. Declared:
/// the space before an operator that an equation breaks at is not charged, as the
/// reserve was measured for a blank between words only.
#[inline]
pub(crate) fn line_end(used: f64, item: &Item, trail_reserve: f64) -> f64 {
    let blank = match item.math {
        Some(_) => 0.0,
        None => item.width - item.content_width,
    };
    used + item.content_width + blank * trail_reserve
}

/// Hold together the items of a paragraph, in logical order, that no line may
/// end between. What cut them apart, runs or faces, is no place to break: a
/// line ends between two beside a tab, an inline object or a break, at a
/// space, where the paragraph allows it (`ea`), and where UAX #14 finds a
/// break in the text they make.
///
/// Declared: a space breaks here even before a slash or an exclamation mark,
/// or after an opening bracket (LB13, LB14), where UAX #14 finds no break, and
/// so none is made inside one run. A note reference is text to UAX #14, so it
/// stays with the word before it. A non-breaking hyphen (§17.3.3.18) at the
/// end of a run is a plain one here and ends the word.
pub(crate) fn hold_words(items: &mut [Item], ea: EaToggles) {
    let no_space_between = |before: &Item, after: &Item| {
        let at_space = before.text.ends_with(' ') || after.text.starts_with(' ');
        let at_object = before.stands_alone() || after.stands_alone();
        !(at_space || at_object || before.break_after.ends_line())
    };
    for word in items
        .chunk_by_mut(no_space_between)
        .filter(|word| word.len() > 1)
    {
        let text: String = word.iter().map(|it| it.text.as_str()).collect();
        let mut breaks = unicode_linebreak::linebreaks(&text)
            .map(|(at, _)| at)
            .peekable();
        let mut at = 0;
        for item in word {
            at += item.text.len();
            while breaks.next_if(|b| *b < at).is_some() {}
            let seam = text[..at]
                .chars()
                .next_back()
                .zip(text[at..].chars().next());
            let is_break = at == text.len()
                || breaks.peek() == Some(&at)
                || seam.is_some_and(|(b, a)| ea.allow_break(b, a));
            if item.break_after == BreakAfter::Allowed && !is_break {
                item.break_after = BreakAfter::Held;
            }
        }
    }
}

/// How far past the line's end the summed advances may land and still fit:
/// float rounding only. A right or decimal tab's advance is its stop minus
/// the text after it, and adding that text back can land a few ulps past the
/// stop, so text after a right tab at the margin wrapped to a line of its
/// own. A millionth of a pixel is many orders above that rounding and far
/// below any calibrated slack (the smallest measured is 0.69 px, C5 above).
const FIT_SLACK: f64 = 1e-6;

/// How much of a line is full at the least where an equation ends it at a better
/// operator than the last that fits. Nearer to its start such an operator does not
/// count.
///
/// Declared: it is chosen between two places measured in Word. An equals sign after
/// .145 of the line does not count against a later plus, and one after .197 does.
/// Whether it is a share of the line was not measured, nor any other pair, nor a line
/// with text before the equation. It holds for all of them here.
const LEAST_BEFORE_BREAK: f64 = 1.0 / 6.0;

/// Greedily pack shaped [`Item`]s into lines that fit the content width: fill
/// the current line until it does not take the next item ([`LineFit::takes`]),
/// then start a new one (honoring mandatory/page breaks and resolving tab
/// advances against the line each tab lands on — `resolve_tab`). Returns the
/// per-line item groups the caller turns into `PagedLine`s. Carries the legacy
/// trailing-space half-reserve (compatMode 12) so a line's final blank does not
/// force an early break. Governing spec: §17.3 line breaking; UAX #14 supplies
/// the break opportunities upstream in `collect_items`.
pub(crate) fn pack_lines(items: Vec<Item>, available_width: f64, first_line_indent: f64, font_cache: &FontCache, tab_stops: &ResolvedTabStops, base_rtl: bool) -> Vec<LayoutLine> {
    let looks = tab_lookaheads(&items);
    let first_line_indent = crate::wml::paragraph::first_line_indent(first_line_indent, &items);

    let mut lines: Vec<LayoutLine> = Vec::new();
    let mut current = LayoutLine::new();
    let line_width = |idx: usize| -> f64 {
        available_width - if idx == 0 { first_line_indent } else { 0.0 }
    };
    // The same for one that holds what sets it as a display equation.
    let line_room = |idx: usize, line: &LayoutLine, item: &Item| -> f64 {
        let display = line.display.or(item.display());
        display.map_or(line_width(idx), |d| d.room(line_width(idx)))
    };
    // Where a line starts in the paragraph's logical advance space (x = 0 at
    // the leading indent): only the FIRST line carries the first-line offset
    // (§17.3.1.12), which a hanging indent makes negative — that line is drawn
    // starting left of the indent, so its tabs are measured from there.
    let leading = |idx: usize| -> f64 {
        if idx == 0 { first_line_indent } else { 0.0 }
    };

    let fit = LineFit::of(&items);

    for (i, mut item) in items.into_iter().enumerate() {
        let hard_break = item.break_after;
        let mandatory_after = item.break_after.ends_line();

        // Tab advances resolve HERE, against the line being filled, because
        // §17.3.1.37 measures stops from the line's leading edge — see
        // `resolve_tab`.
        //
        // A tab CANNOT reach the wrap branch below: every tab item carries
        // `text: "\t"`, so `is_only_whitespace()` is true and the `continue`
        // fires first. An earlier version added a re-resolve there with a comment
        // claiming a wrapped tab is re-measured against the fresh line; that is
        // unreachable, and the comment described behaviour the code cannot
        // produce. Removed rather than made reachable — making it fire would
        // change where tabs land, which is a behaviour change needing its own
        // fixture and re-baseline, not a tidy-up.
        if let Some(abs) = item.tab.as_ref().and_then(|t| t.absolute) {
            // §17.3.3.23: an absolute tab whose position the pen has passed
            // advances to it on the next line.
            let back = match abs.alignment {
                TabAlignment::Right | TabAlignment::Decimal => looks[i].following_width,
                TabAlignment::Center => looks[i].following_width / 2.0,
                TabAlignment::Left => 0.0,
            };
            let x = leading(lines.len()) + current.width();
            if !current.is_empty() && abs.target(tab_stops.edges) - back < x - 0.5 {
                lines.push(std::mem::replace(&mut current, LayoutLine::new()));
            }
        }
        if item.tab.is_some() {
            resolve_tab(&mut item, leading(lines.len()) + current.width(), looks[i], tab_stops);
        }
        item.fit_rule(line_width(lines.len()));

        if fit.takes(
            current.items.last(),
            current.width(),
            i,
            &item,
            line_room(lines.len(), &current, &item),
            available_width,
        ) {
            current.push(item, font_cache);
        } else {
            let mut full = std::mem::replace(&mut current, LayoutLine::new());
            // A space at the wrap is dropped; an inline object there, which
            // carries no text, starts the new line.
            if item.is_only_whitespace() {
                full.dropped_space = Some(Box::new(item));
                lines.push(full);
                continue;
            }
            lines.push(full);
            item.fit_rule(line_width(lines.len()));
            current.push(item, font_cache);
        }

        if mandatory_after {
            current.ends_with = hard_break;
            lines.push(std::mem::replace(&mut current, LayoutLine::new()));
        }
    }

    if !current.is_empty() {
        lines.push(current);
    }
    // The lines are known now, and so are those that keep no kashida.
    let n = lines.len();
    for (idx, line) in lines.iter_mut().enumerate() {
        if LineEnd::of(line.ends_with, idx + 1 == n).as_last {
            kashida::set_as_last(&mut line.items, leading(idx), f64::INFINITY, tab_stops);
        }
    }
    // UAX#9 L2: reorder each finalized line's items into visual order (after
    // line-breaking, per the algorithm), splitting an item whose characters
    // take two levels. No-op for lines with no right-to-left text or
    // direction markup. And its drawings find their room in it.
    for line in &mut lines {
        line.splits = bidi_reorder_line(&mut line.items, base_rtl);
        line.drawing_extra = fit_drawings(line.items.iter(), &mut line.max_ascent, &mut line.max_descent, font_cache);
        // A line of a narrow cell has one word, and a list that grows has room for four.
        line.items.shrink_to_fit();
    }
    lines.shrink_to_fit();
    lines
}

/// Fold one item's vertical extent into a line box's running metrics. An
/// inline drawing has none: the finished line takes it in ([`fit_drawings`]).
///
/// THE single spelling of the chain, for both WML packers: `LayoutLine::push`
/// (float-free) and `pack_lines_around_floats` (float-aware). It was written
/// twice, and the copies diverged — the OMML commit added the `math` arm to
/// `push` alone, so a math atom on a line wrapping a float fell through to the
/// *font* branch (an atom has empty `text` and no `image`/`text_box`) and
/// measured as ordinary text: the line box came out short by the atom's stacked
/// height and the equation overprinted the line above. Shipped, undetected,
/// because no fixture paired `m:oMath` with a `wp:anchor`. One function now, so
/// the compiler keeps the two readers in step.
///
/// Arm order is significant: a math atom and an inline drawing carry empty
/// `text`, so each must be tested before the font. A check box carries none
/// either, and takes the font's line: it is a character of its style's size.
pub(crate) fn accumulate_item_metrics(
    item: &Item,
    asc: &mut f64, desc: &mut f64, fpt: &mut f64,
    font_cache: &FontCache,
) {
    *fpt = fpt.max(item.style.font_pt);
    if item.inline_drawing().is_some() {
        return;
    }
    // A math atom's own height holds a line of its paragraph's text, and more
    // where a fraction or a script needs it.
    let (a, d) = item.math.as_ref().map_or_else(|| text_line(&item.style, font_cache), |m| (m.ascent, m.descent));
    *asc = asc.max(a);
    *desc = desc.max(d);
}

/// The ascent and the descent of a line of text in `style`.
pub(crate) fn text_line(style: &RunStyle, font_cache: &FontCache) -> (f64, f64) {
    let family = style.line_metrics_family.as_deref().unwrap_or(&style.family);
    let Some(font) = font_cache.resolve(family, if style.bold { 700 } else { 400 }, style.italic) else {
        let approx = pt_to_px(style.font_pt);
        return (approx * 0.8, approx * 0.2);
    };
    let m = font_metrics(font, style.font_pt);
    (m.ascent, m.descent + crate::effective_line_gap(&m))
}

/// Make the line of `items` as tall as the drawings set in it need, from the
/// `ascent` and `descent` of its text, and return its `drawing_extra`: how
/// much taller than its text that makes it.
///
/// MEASURED IN WORD: the tallest drawing's room stands on the baseline, and
/// the descent of the words beside it hangs below. Blanks hang nothing there,
/// so a drawing with no word beside it makes the line as tall as its room. But
/// a line is as tall as its text at the least, with no word in it too and
/// however low its drawings are (single-spaced, in compatibility modes 12, 14
/// and 15). The extra is the part `ParagraphLayout::line_height` does not scale.
///
/// Declared, not measured:
/// - In a line with no text at all, that text is the drawing's own run's.
///   Word's is the paragraph mark's.
/// - A drawing lower than its line of text, with no word beside it, stands at
///   the top of the line. On the baseline of such text it would stand lower.
///   But a line of exact height has its baseline where its text has it,
///   however low the line is, so a rule in a line of 1 pt would be drawn over
///   the next line.
pub(crate) fn fit_drawings<'a>(
    items: impl Iterator<Item = &'a Item> + Clone, ascent: &mut f64, descent: &mut f64, font_cache: &FontCache,
) -> f64 {
    let room = |i: &Item| i.inline_drawing().map(|((w, h), room, _)| room.around((0.0, 0.0, w, h)).3);
    let Some((drawing, room)) = items.clone().filter_map(|i| room(i).map(|h| (i, h))).max_by(|a, b| a.1.total_cmp(&b.1)) else {
        return 0.0;
    };
    if *ascent + *descent == 0.0 {
        let (above, below) = text_line(&drawing.style, font_cache);
        *descent = above + below;
    }
    let text = *ascent + *descent;
    let mut words = items.filter(|i| i.inline_drawing().is_none() && !i.is_only_whitespace()).peekable();
    if room > *ascent || (room > 0.0 && words.peek().is_none()) {
        let mut hanging = 0.0;
        words.for_each(|i| accumulate_item_metrics(i, &mut 0.0, &mut hanging, &mut 0.0, font_cache));
        *descent = text.max(room + hanging) - room;
        *ascent = room;
    }
    *ascent + *descent - text
}

/// One horizontal run of items within a line, starting at `x_start`. A line
/// with no float exclusions has exactly one segment spanning its full width;
/// a line wrapping around a float has one segment per free interval. Making
/// this the universal model keeps the renderer/justifier float-agnostic.
#[derive(Clone, Default)]
pub(crate) struct LineSegment {
    pub(crate) x_start: f64,
    pub(crate) items: Vec<Item>,
    /// What aligns it again once the page has put its own text in it
    /// ([`Unaligned`]).
    pub(crate) unaligned: Option<Box<Unaligned>>,
}

/// A segment as it was before its alignment stretched it or hung its ending
/// blank, kept when an item's text depends on the page it lands on
/// ([`Item::text_depends_on_page`]).
///
/// Both write over the items' measures: spaces widen or close, a pitch is
/// dealt into the glyphs, and what each was given cannot be told from the
/// result. So the measures are kept, and only they: the rest of an item, such
/// as its colour, can change until its page is done.
#[derive(Clone)]
pub(crate) struct Unaligned {
    pub(crate) align: LineAlign,
    pub(crate) end: LineEnd,
    /// The edges it is aligned between, from its start, so that they move
    /// with it.
    pub(crate) left: f64,
    pub(crate) right: f64,
    pub(crate) measures: Vec<Measure>,
}

/// What aligning a line changes of an item.
#[derive(Clone)]
pub(crate) struct Measure {
    width: f64,
    content_width: f64,
    shaped: Option<ShapedRun>,
}

impl Measure {
    pub(crate) fn of(item: &Item) -> Self {
        Self {
            width: item.width,
            content_width: item.content_width,
            shaped: item.shaped.clone(),
        }
    }

    pub(crate) fn put_back(self, item: &mut Item) {
        (item.width, item.content_width) = (self.width, self.content_width);
        item.shaped = self.shaped;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BreakAfter {
    /// The next item goes on with the same word, in another face
    /// (`wml::word_faces`): no line ends here.
    Never,
    /// The next item is of another run, or in a face of its own, and no line
    /// may end between the two ([`hold_words`]). One does only inside a word
    /// wider than the line.
    Held,
    Allowed,
    /// `<w:br/>` or `<w:cr/>` — force a new line, paragraph continues.
    Mandatory,
    /// `<w:br w:type="page"/>` — force a new line *and* close the page.
    PageBreak,
    /// `<w:br w:type="column"/>` — force a new line and move to the next
    /// column, or the next page past the last column (§17.18.4).
    ColumnBreak,
}

impl BreakAfter {
    /// Whether the line ends here however much room is left on it.
    pub(crate) fn ends_line(self) -> bool {
        !matches!(self, Self::Never | Self::Held | Self::Allowed)
    }

    /// Whether the word goes on in the next item.
    pub(crate) fn goes_on(self) -> bool {
        matches!(self, Self::Never | Self::Held)
    }
}

/// How a line ends, or the part of one in the room beside a float.
#[derive(Clone, Copy)]
pub(crate) struct LineEnd {
    /// It is set as its paragraph's last line, which it is or a page or column
    /// break ends it: `both` does not stretch it (`LineAlign::place`), and it
    /// has no kashida (`kashida::set_as_last`).
    pub(crate) as_last: bool,
    /// The text goes on in the next line or room, so a space at its end is one
    /// it wraps at.
    pub(crate) wraps: bool,
}

impl LineEnd {
    /// How a line that ends with `break_after` does, the paragraph's `last` or
    /// not.
    pub(crate) fn of(break_after: BreakAfter, last: bool) -> Self {
        Self {
            as_last: last || matches!(break_after, BreakAfter::PageBreak | BreakAfter::ColumnBreak),
            wraps: !last && !break_after.ends_line(),
        }
    }
}

/// The characters a run's text carries for its page and column breaks, at
/// the breaks' own positions: Unicode's own mandatory breaks (UAX #14 class
/// BK), so text after a break in the same run follows it.
pub(crate) const PAGE_BREAK_CHAR: char = '\u{000C}';
pub(crate) const COLUMN_BREAK_CHAR: char = '\u{000B}';

/// What an [`Item`] draws in the place of a character, with no text for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DrawnMark {
    /// A check box (FORMCHECKBOX, §17.16.5.20).
    CheckBox { checked: bool },
    /// The rule between a page's text and its notes: part of the line for a
    /// separator (§17.11.23), all of it for a continuation separator
    /// (§17.11.1).
    NoteRule { whole_line: bool },
}

#[derive(Clone)]
pub(crate) struct Item {
    pub(crate) text: String,
    /// Shared by the words of its run and by the copies of them that the pages and
    /// the selection keep: a document has a million words and few styles.
    pub(crate) style: Rc<RunStyle>,
    pub(crate) width: f64,
    /// Width excluding trailing whitespace. Used by the line packer to decide
    /// whether an item fits — trailing whitespace hangs off the line edge.
    pub(crate) content_width: f64,
    pub(crate) break_after: BreakAfter,
    /// Shaped glyph data from rustybuzz. `None` for image items or
    /// when no font was loaded (fallback to estimated widths).
    pub(crate) shaped: Option<ShapedRun>,
    /// `Some` when this item represents an inline image (rendered via
    /// `drawImage` instead of `fillText`). `text` is empty in this case;
    /// `width` is the image's display width in CSS pixels.
    /// Boxed, like a text box: few items have one, and each has the room for it.
    pub(crate) image: Option<Box<ImageItem>>,
    pub(crate) field: Option<FieldCode>,
    pub(crate) tab: Option<TabInfo>,
    pub(crate) text_box: Option<Box<TextBoxContent>>,
    pub(crate) footnote_id: Option<i64>,
    pub(crate) endnote_id: Option<i64>,
    /// `Some` when this item is a laid-out OMML math atom ([`Item::equation`]).
    /// Boxed to keep `Item` small (the payload is a whole flattened box-and-glue
    /// tree). Every math-free doc leaves this `None`, so all cloning/packing stays
    /// byte-identical.
    pub(crate) math: Option<Box<MathBox>>,
    /// `Some` when this item is a mark that `wml::render` draws. It is set as a
    /// character of its style's size: `text` is empty, and its line takes that
    /// size's ascent and descent.
    pub(crate) drawn_mark: Option<DrawnMark>,
    /// Hyperlink target for this item, if it sits inside a `<w:hyperlink>`.
    /// `"url:<href>"` for external links, `"anchor:<bookmark>"` for internal.
    /// Used to build clickable link rectangles for the JS hit-test layer.
    pub(crate) link: Option<Rc<str>>,
    /// Name of a `<w:bookmarkStart>` anchored at this item's position, if any.
    /// Used as the scroll target for internal anchor links. Paragraph-first
    /// granularity: the paragraph's first item carries its bookmark(s).
    pub(crate) bookmark: Option<String>,
    /// Comment-range ids covering this item (§17.13.4 — `commentRangeStart`/
    /// `commentRangeEnd`). The per-item highlight carrier: a flat marker scan in
    /// `collect_items` stamps every item with the set of comment ranges open at
    /// its position, with open-id state carried ACROSS paragraphs by the
    /// `OPEN_COMMENT_IDS` thread-local (comment ranges routinely span
    /// paragraphs). Mirrors the `link`/`bookmark` post-hoc stamp — it never
    /// changes widths, so the geometry hot loop (`pack_lines`/`justify`) is
    /// untouched. `SmallVec<[i64; 1]>` is allocation-free in the common 0/1-id
    /// case; only overlapping ranges spill to the heap. Read by `comment_rects`
    /// (the post-layout pairing/overlap accessor) — kept generic (no `kind`
    /// enum) so a future search-highlight / track-change carrier can reuse it.
    pub(crate) comment_ids: CommentIds,
    /// Byte offset of this item's `text` into the paragraph's
    /// LOGICAL text (the `collect_items` emit-order, post-`to_uppercase`,
    /// pre-`pack_lines`, pre-marker-insert concatenation of every collected
    /// `Item.text`). Stamped in `collect_items` BEFORE packing, so it rides
    /// through `pack_lines` AND `bidi_reorder_line`, whose split gives each
    /// piece its own part of the span — a painted item in VISUAL order still
    /// carries its LOGICAL start. `CHAR_START_SENTINEL` for items NOT born in `collect_items`
    /// (numbering markers, images, footnote refs, page breaks): hit-test on a
    /// sentinel snaps to para-start (byte 0), `selectionRects` paints it when the
    /// covered range includes byte 0. Additive like `comment_ids` — never touches
    /// geometry, invisible to the oracle `geometry_dump`.
    pub(crate) char_start: u32,
    /// Byte length of this item's LOGICAL span, stamped as
    /// `text.len()` at collect time. The single span-length source for
    /// `selectionRects`: the PAGE/NUMPAGES post-layout pass mutates a
    /// stored item's `text`/`width`/`shaped` in place ('11' painted vs '1'
    /// collected), so the logical span must NOT be re-derived from the possibly-
    /// mutated `text.len()`. `0` for sentinel items.
    pub(crate) char_len: u32,
    /// This item's bidi embedding-level parity (`level % 2 == 1`),
    /// stamped in `bidi_reorder_line`, which also stores a shaped item's
    /// glyphs in that direction, but not a left-to-right list number's. The
    /// x↔byte mirror gates on `ShapedRun.rtl` (actual glyph storage order),
    /// which still DISAGREES for a run of one glyph, which has no order.
    /// `false` at collect time.
    pub(crate) rtl: bool,
    /// Its place among its line's items as the text reads, which the bidi
    /// pass stamps where it puts them in the order they are drawn; zero on a
    /// line it leaves in order (`select::items_in_reading_order`).
    pub(crate) line_order: u32,
    /// The explicit codes the bidi pass reads this item's text under: the
    /// `w:dir` and `w:bdo` elements around its run (§17.3.2.8, §17.3.2.3) as
    /// collected, then those in force where its text starts
    /// (`carry_explicits`).
    pub(crate) explicit: Explicits,
    /// Its run is marked `rtl` (§17.3.2.30): the bidi pass reads the run's
    /// neutral and weak characters right to left.
    pub(crate) rtl_run: bool,
    /// `Some` when this item is a list number (§17.9), with how far into its
    /// slot its text starts: a right-to-left paragraph's number ends its
    /// slot, at the line's leading edge, and the room to the text is on its
    /// left (§17.9.7, §17.9.28). Zero in a left-to-right paragraph.
    pub(crate) list_number: Option<f64>,
    /// The join of an Arabic word that its paragraph lengthens
    /// (`wml::kashida`), its length counted in the item's widths and glyphs.
    pub(crate) join: Option<Box<Join>>,
}

thread_local! {
    static NEUTRAL_STYLE: Rc<RunStyle> = Rc::default();
}

impl Default for Item {
    /// A neutral sentinel item: empty text, the default run style, zero widths,
    /// no payload. Cannot be `#[derive]`d — a derived `char_start` would be `0`,
    /// but the sentinel convention needs `CHAR_START_SENTINEL` (`u32::MAX`), and
    /// `char_start` is oracle-INVISIBLE so a wrong `0` passes the geometry pins
    /// while silently corrupting hit-test/selection (only the select suite catches
    /// it). Every collapsed sentinel literal starts from this and sets its own
    /// non-default fields (payload / width / style / char span) before the spread.
    fn default() -> Self {
        Item {
            text: String::new(),
            style: NEUTRAL_STYLE.with(Rc::clone),
            width: 0.0,
            content_width: 0.0,
            break_after: BreakAfter::Allowed,
            shaped: None,
            image: None,
            field: None,
            tab: None,
            text_box: None,
            footnote_id: None,
            endnote_id: None,
            math: None,
            drawn_mark: None,
            link: None,
            bookmark: None,
            comment_ids: CommentIds::new(),
            char_start: CHAR_START_SENTINEL,
            char_len: 0,
            rtl: false,
            line_order: 0,
            explicit: Explicits::default(),
            rtl_run: false,
            list_number: None,
            join: None,
        }
    }
}

#[cfg(test)]
impl Item {
    /// Serialize every field into the oracle ITEM stream. One line,
    /// no trailing newline; the caller owns indentation and the line terminator.
    ///
    /// The opening exhaustive destructure (NO rest-dots) is a COMPILE-TIME
    /// completeness guard, the pattern `CellStyle::hash_into` (sml/model.rs)
    /// established: adding a 21st field to `Item` fails to compile until it is
    /// bound and emitted here. That guard is owed — `math` reached
    /// `LayoutLine::push` but not `accumulate_item_metrics`, shipping a real
    /// mis-measure, because nothing forced the two readers to stay in step.
    ///
    /// NO COORDINATES: `width`/`content_width` are per-item ADVANCES, not page
    /// positions, so a pure repositioning (margins, page size, baseline maths)
    /// moves the LINE stream and leaves this byte-identical — and "line RED /
    /// items GREEN" is itself the diagnosis.
    /// `styles` is a first-appearance intern table of rendered `RunStyle`s: the
    /// item emits `y{index}` and the table is printed once at the head of the
    /// dump. Inlining all 24 style fields per item cost ~180 bytes each and made
    /// a one-field change a whole-file diff; interning makes it ONE changed table
    /// row plus the items that moved to it, and shrinks the goldens ~4x.
    pub(crate) fn dump_into(
        &self, out: &mut String, styles: &mut Vec<String>,
        glyphs: &mut crate::wml::page::GlyphStream,
    ) {
        use std::fmt::Write;
        let Item {
            text, style, width, content_width, break_after, shaped, image, field,
            tab, text_box, footnote_id, endnote_id, math, drawn_mark, link, bookmark,
            comment_ids, char_start, char_len, rtl, explicit, rtl_run, list_number, join,
            // The order the text reads in, which the spans give already.
            line_order: _,
        } = self;
        // This item's contribution to the GLYPH stream, emitted here (not
        // in a second walk) so `shaped` and `math` are read by the SAME
        // exhaustive destructure that guards the ITEM stream. One token per item:
        // the run's vocabulary reference, `-` when the item shaped nothing, and a
        // bracketed list for a math atom's per-node runs (an atom's item shapes
        // nothing itself — its glyphs hang off `MathNode::Glyph`).
        {
            let mut tok = match shaped {
                Some(s) => glyphs.intern(s),
                None => "-".to_string(),
            };
            if let Some(m) = math {
                let inner: Vec<String> = m.nodes.iter().filter_map(|n| match n {
                    crate::wml::math::MathNode::Glyph { shaped: Some(s), .. } => Some(glyphs.intern(s)),
                    crate::wml::math::MathNode::Glyph { shaped: None, .. } => Some("-".to_string()),
                    // `Rule`/`VRule` are filled rects and `GlyphOutline` is a
                    // MATH size-variant painted from its path — none of the three
                    // owns a `ShapedRun`, so none is expressible here. Named
                    // rather than caught by a `_` arm so that a FIFTH variant
                    // reds this site too: the chars walk below would red on it
                    // anyway, and an author who satisfied only that one would
                    // leave a glyph-bearing variant silently absent from this
                    // stream — the two-readers-one-enforced shape again.
                    crate::wml::math::MathNode::Rule { .. }
                    | crate::wml::math::MathNode::VRule { .. }
                    | crate::wml::math::MathNode::GlyphOutline { .. } => None,
                }).collect();
                if !inner.is_empty() {
                    tok.push_str(&format!("[{}]", inner.join(" ")));
                }
            }
            glyphs.push_token(tok);
        }
        let mut rendered = String::new();
        style.dump_into(&mut rendered);
        let y = styles.iter().position(|s| *s == rendered).unwrap_or_else(|| {
            styles.push(rendered);
            styles.len() - 1
        });
        let _ = write!(out, "y{y} w{width:.2} cw{content_width:.2} ");
        if *char_start == CHAR_START_SENTINEL {
            let _ = write!(out, "c- ");
        } else {
            let _ = write!(out, "c{char_start}+{char_len} ");
        }
        let _ = write!(out, "{text:?}");
        match break_after {
            BreakAfter::Allowed => {}
            BreakAfter::Never => out.push_str(" brk=N"),
            BreakAfter::Held => out.push_str(" brk=H"),
            BreakAfter::Mandatory => out.push_str(" brk=M"),
            BreakAfter::PageBreak => out.push_str(" brk=P"),
            BreakAfter::ColumnBreak => out.push_str(" brk=C"),
        }
        if *rtl {
            out.push_str(" rtl");
        }
        // Written only when set, so items outside direction markup dump as
        // before.
        if !explicit.is_empty() {
            let _ = write!(out, " dir{explicit:?}");
        }
        if *rtl_run {
            out.push_str(" rtlrun");
        }
        if let Some(inset) = list_number.filter(|inset| *inset != 0.0) {
            let _ = write!(out, " inset{inset:.2}");
        }
        if join.is_some() {
            let _ = write!(out, " drawn{:?}", self.drawn_text());
        }
        if let Some(s) = shaped {
            // `rtl` here is glyph STORAGE order (≠ `Item::rtl`, bidi parity) and
            // gates the x↔byte mirror, so both are folded. `text` is emitted only
            // when it disagrees with the item's — the PAGE/NUMPAGES post-pass
            // rewrites one and not the other.
            let _ = write!(out, " sh{}g adv{:.2} r{} s{}",
                s.glyphs.len(), s.total_advance, s.rtl as u8, s.is_simple as u8);
            if s.text != *text {
                let _ = write!(out, " shtext{:?}", s.text);
            }
        }
        // The payload destructures below are the same completeness guard as the
        // `Item` one above, applied to the structs that HANG off an item: both
        // are complete today, so what they buy is that the NEXT field (a
        // text-box inset, say) cannot reach the painter while staying
        // invisible to this stream. Every field of both affects what is
        // drawn, but a picture's `list_marker`, which affects what selects it.
        if let Some(ImageItem {
            rel_id, width_px, height_px, room: Room { left, top, right, bottom }, style, list_marker,
        }) = image.as_deref() {
            let _ = write!(out, " img{rel_id:?} h{height_px:.2} dist{left:.2},{top:.2},{right:.2},{bottom:.2}");
            if *list_marker {
                out.push_str(" marker");
            }
            // Written only when set, so pictures without one dump as before.
            let PictureStyle { outline, crop, recolor, alpha, transform, shape, effects } = &style.as_deref().cloned().unwrap_or_default();
            if let Some(crate::engine::border::Edge { color, width_px, dash, style }) = outline {
                let _ = write!(out, " ln{color}/{width_px:.2}/{style:?}/{dash:?}");
            }
            if let Some(shape) = shape {
                let _ = write!(out, " shape{shape:?}");
            }
            if let Some(shadow) = &effects.shadow {
                let _ = write!(out, " shadow{shadow:?}");
            }
            if let Some(layered) = &effects.layered {
                let _ = write!(out, " {layered:?}");
            }
            if let Some(crate::engine::images::ImageCrop { src, fill }) = crop {
                let rect = |r: &crate::engine::images::RelativeRect| format!("{:.4},{:.4},{:.4},{:.4}", r.l, r.t, r.r, r.b);
                let _ = write!(out, " crop{}/{}", rect(src), rect(fill));
            }
            if let Some(crate::engine::images::Recolor(text)) = recolor {
                let _ = write!(out, " recolor{text}");
            }
            if *alpha < 1.0 {
                let _ = write!(out, " alpha{alpha:.4}");
            }
            // The frame's width only for a turned picture: an upright one's
            // is its item's less the room at its sides.
            if *transform != Transform::default() {
                let Transform { rot, flip_h, flip_v } = *transform;
                let _ = write!(out, " turn{rot:.4}/{}/{} w{width_px:.2}", u8::from(flip_h), u8::from(flip_v));
            }
        }
        if let Some(f) = field {
            // The kind, then its format only when it names one, so a plain
            // field reads `fld=Page`.
            let (kind, format) = match f {
                FieldCode::Page(n) => ("Page", n),
                FieldCode::NumPages(n) => ("NumPages", n),
                FieldCode::Section(n) => ("Section", n),
                FieldCode::SectionPages(n) => ("SectionPages", n),
            };
            let _ = write!(out, " fld={kind}");
            if *format != field::NumberFormat::default() {
                let _ = write!(out, "{format:?}");
            }
        }
        if let Some(t) = tab {
            let _ = write!(out, " tab={:?}", t.leader);
        }
        // `lines` and `rows` are emitted as COUNTS here and walked in full by
        // `PagedLine::dump_into`, which recurses into the interior stream.
        if let Some(TextBoxContent { raw, lines, rows, floats, width_px, height_px, room, frame, rule }) = text_box.as_deref() {
            let _ = write!(out, " tbx{width_px:.2}x{height_px:.2} raw{} lines{} ",
                raw.is_some() as u8, lines.len());
            frame.dump_into(out);
            // Written only when there are some, so boxes without a table, or
            // without a float in one, dump as before.
            if !rows.is_empty() {
                let _ = write!(out, " rows{}", rows.len());
            }
            if *room != Room::default() {
                let Room { left, top, right, bottom } = room;
                let _ = write!(out, " room{left:.2},{top:.2},{right:.2},{bottom:.2}");
            }
            if !floats.images.is_empty() || !floats.text_boxes.is_empty() {
                let _ = write!(out, " floats{}+{}", floats.images.len(), floats.text_boxes.len());
            }
            if let Some(rule) = rule {
                let _ = write!(out, " rule{:.2},{:.2}", rule.share, rule.lead);
            }
        }
        match drawn_mark {
            Some(DrawnMark::CheckBox { checked }) => { let _ = write!(out, " cbx{}", u8::from(*checked)); }
            Some(DrawnMark::NoteRule { whole_line }) => { let _ = write!(out, " noterule{}", u8::from(*whole_line)); }
            None => {}
        }
        if let Some(id) = footnote_id {
            let _ = write!(out, " fn{id}");
        }
        if let Some(id) = endnote_id {
            let _ = write!(out, " en{id}");
        }
        if let Some(m) = math {
            // The atom's `w/a/d` are already in the LINE stream's `M{…}` token;
            // what only this stream sees is WHICH CHARACTERS the atom renders —
            // the class of bug an all-geometry oracle cannot express.
            let mut chars = String::new();
            // Exhaustive over every variant's PAYLOAD (NO rest-dots) — the
            // `CellStyle::hash_into` completeness guard one level down, and the
            // deepest hole this dump had: adding a field to any `MathNode`
            // variant fails to compile HERE until a decision is recorded about
            // which stream owns it. The precedent is `Item::math` itself, which
            // reached `LayoutLine::push` but not `accumulate_item_metrics` and
            // shipped a real mis-measure because nothing forced its two readers
            // to stay in step.
            //
            // Where the `_`-bound fields actually go, one class at a time:
            //  * `shaped` IS read — by the GLYPH-stream walk at the top of this
            //    same function, which interns each math run's glyph vector;
            //  * `dx`/`dy`/`x`/`y`/`w`/`thickness`/`height`/`segs` are atom
            //    INTERIOR COORDINATES and this stream is coordinate-free by
            //    construction (see the doc above), so it cannot adopt them;
            //  * `style` and `color` are neither — they are content this stream
            //    could express, and does NOT. A math glyph's weight, size and
            //    colour are pinned by no golden.
            // Both holes are declared, not hypothetical. The atom's OUTER box
            // rides `M{w,a,d}` here and `geometry_dump`, but the interior is
            // pinned by neither: +5px on every `Rule` x-shift reds ONE bespoke
            // test (`math_bar_overline_spans_width`) and +3px on every `Glyph`
            // dx/dy reds five, with all 18 math goldens and
            // `math_fixtures_geometry_pinned` green either way (measured).
            // Closing them means a math-geometry stream and a math-style token —
            // both re-record goldens, so neither belongs in a compile-time guard.
            for n in &m.nodes {
                match n {
                    crate::wml::math::MathNode::Glyph { text, dx: _, dy: _, style: _, shaped: _ } =>
                        chars.push_str(text),
                    crate::wml::math::MathNode::GlyphOutline {
                        ch, dx: _, dy: _, pt_equiv: _, color: _, segs: _,
                    } => chars.push_str(ch),
                    crate::wml::math::MathNode::Rule { x: _, y: _, w: _, thickness: _, color: _ } =>
                        chars.push('\u{2500}'),
                    crate::wml::math::MathNode::VRule { x: _, y: _, thickness: _, height: _, color: _ } =>
                        chars.push('\u{2502}'),
                }
            }
            let _ = write!(out, " math w{:.2} a{:.2} d{:.2} n{} disp{} {chars:?}",
                m.width, m.ascent, m.descent, m.nodes.len(),
                m.display.is_some_and(|d| d.align.is_some()) as u8);
        }
        if let Some(l) = link {
            let _ = write!(out, " link{l:?}");
        }
        if let Some(b) = bookmark {
            let _ = write!(out, " bm{b:?}");
        }
        if !comment_ids.is_empty() {
            let _ = write!(out, " cmt{comment_ids:?}");
        }
    }
}

/// Per-item comment-range id set (see `Item::comment_ids`). Inline up to one id.
pub(crate) type CommentIds = SmallVec<[i64; 1]>;

/// The most comment ranges that text stands in at once. Every item keeps the
/// ids of all of them, and past a few their colours over each other are one. A
/// range that would be one more is not shaded; its comment is still listed, at
/// its place.
const MAX_OPEN_COMMENTS: usize = 64;

/// The `Item::char_start`/`char_len` sentinel for items NOT born in
/// `collect_items` (numbering markers, inline images, footnote/endnote refs,
/// page breaks, bookmarks). Hit-test snaps a sentinel to paragraph-start.
pub(crate) const CHAR_START_SENTINEL: u32 = u32::MAX;

/// A text box set in a line, or a Word shape, group or canvas set as one: its
/// content's markup until the line's host lays it out
/// (`wml::render::layout_inline_text_boxes`), then its story's lines, table
/// rows and the floats its table cells hold, or a group's members, box-local.
/// A shape with no text of its own has no content, and draws only its frame.
#[derive(Clone)]
pub(crate) struct TextBoxContent {
    pub(crate) raw: Option<BoxContent>,
    pub(crate) lines: Vec<PagedLine>,
    pub(crate) rows: Vec<PagedTableRow>,
    pub(crate) floats: StoryFloats,
    pub(crate) width_px: f64,
    pub(crate) height_px: f64,
    pub(crate) room: Room,
    pub(crate) frame: TextBoxFrame,
    /// `Some` for a horizontal rule, whose width and room the line it is
    /// laid in gives it ([`Item::fit_rule`]).
    pub(crate) rule: Option<VmlRule>,
}

/// A page field: a number that depends on where the page falls (§17.16.5),
/// with its `\*` number format. Its item is laid out with the page's value
/// when one is known (`with_page_fields`), else with the cached result, which
/// `substitute_page_text` replaces once the page count is known. A running
/// head (STYLEREF) depends on the page too, but is no code: it is settled
/// while its header or footer is laid out for the page (`show_running_head`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FieldCode {
    /// PAGE: the page's number, in its section's format unless the field
    /// names one.
    Page(field::NumberFormat),
    /// NUMPAGES: the document's page count.
    NumPages(field::NumberFormat),
    /// SECTION: the section's number.
    Section(field::NumberFormat),
    /// SECTIONPAGES: the page count of the page's section.
    SectionPages(field::NumberFormat),
}

/// The values a page gives its page-dependent fields. The page counts are
/// `None` while the pages are still being laid out, and a count field then
/// keeps its stored result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageFields {
    /// The displayed page number and its section's format (§17.6.12).
    pub(crate) page: i64,
    pub(crate) page_style: crate::engine::counter::CounterStyle,
    pub(crate) pages: Option<usize>,
    /// 1-based.
    pub(crate) section: usize,
    pub(crate) section_pages: Option<usize>,
}

impl PageFields {
    pub(crate) fn text(&self, code: FieldCode) -> Option<String> {
        use crate::engine::counter::CounterStyle::Decimal;
        match code {
            FieldCode::Page(f) => Some(f.apply(self.page, self.page_style)),
            FieldCode::NumPages(f) => Some(f.apply(self.pages? as i64, Decimal)),
            FieldCode::Section(f) => Some(f.apply(self.section as i64, Decimal)),
            FieldCode::SectionPages(f) => Some(f.apply(self.section_pages? as i64, Decimal)),
        }
    }
}

thread_local! {
    static PAGE_FIELDS: std::cell::Cell<Option<PageFields>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with page-dependent fields laid out with `fields`' values, so a
/// header or footer breaks and aligns its lines around the real number.
pub(crate) fn with_page_fields<T>(fields: PageFields, f: impl FnOnce() -> T) -> T {
    let previous = PAGE_FIELDS.with(|c| c.replace(Some(fields)));
    let out = f();
    PAGE_FIELDS.with(|c| c.set(previous));
    out
}

/// The text of a page-dependent field under `with_page_fields`, when its
/// value is known.
fn page_field_text(code: FieldCode) -> Option<String> {
    PAGE_FIELDS.with(|c| c.get()).and_then(|fields| fields.text(code))
}

/// The text a run of a field's stored result reads as: its own text, before
/// caps and symbol fonts are applied.
fn stored_text(run: &ooxml_wml::types::Run, deleted: bool, font_cache: &FontCache) -> String {
    RunText::of(run, deleted, None, false, font_cache).text
}

/// Settle a running head at its field's end mark: the stored result, the
/// entries of `queue` from `start`, stays as it is when it already reads as
/// `text`, so its runs keep their own formatting; else `text` takes the
/// place of the result in its first run's formatting, or in the end mark's
/// (`mark`) when there is no result. Not measured in Word: how a changed
/// result is formatted under `\* MERGEFORMAT`.
fn show_running_head<'a>(queue: &mut Vec<Pending<'a>>, start: usize, text: String, mark: RunEntry<'a>, font_cache: &FontCache) {
    let stored: String = queue[start..]
        .iter()
        .map(|p| match p {
            Pending::Run(e) => e.text_override.clone().unwrap_or_else(|| {
                stored_text(e.run, matches!(e.track_change, Some((Revision::Deleted, _))), font_cache)
            }),
            Pending::Math(_) => "\u{FFFC}".to_owned(),
        })
        .collect();
    if stored == text {
        return;
    }
    let first = queue[start..].iter().find_map(|p| match p {
        Pending::Run(e) => Some(e.clone()),
        Pending::Math(_) => None,
    });
    queue.truncate(start);
    queue.push(Pending::Run(RunEntry { field: None, text_override: Some(text), ..first.unwrap_or(mark) }));
}

/// Synthetic scroll-anchor name for a comment's range start, stamped onto the
/// paragraph's first line so `comments()` can resolve it through the same
/// `bookmark_position` page-walk used for real bookmarks. Internal, never user
/// visible; the `\u{1}` prefix cannot collide with a real `w:bookmarkStart`
/// name (which is plain text) or with `_GoBack`.
pub(crate) fn comment_anchor_name(id: i64) -> String {
    format!("\u{1}comment\u{1}{id}")
}

thread_local! {
    /// The comment-range ids currently OPEN at the layout cursor.
    /// `collect_items` is called once per paragraph in document order; a comment
    /// range opened by `<w:commentRangeStart>` in one paragraph stays open until
    /// its `<w:commentRangeEnd>` — which may be paragraphs later — so the open
    /// set must persist ACROSS `collect_items` calls. This thread-local is that
    /// cross-paragraph carrier (single-threaded WASM), mirroring `HYPERLINK_RELS`
    /// / `FIELD_DATES` and avoiding threading a `&mut Vec` through
    /// `layout_paragraph`'s many call sites. Published (cleared) at `run_layout`
    /// start so a re-layout / document switch starts with no open ranges.
    /// Insertion order is preserved (a Vec, not a set) for stable highlight
    /// stacking; ids are deduped on push.
    pub(crate) static OPEN_COMMENT_IDS: std::cell::RefCell<Vec<i64>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static COMMENT_RANGES: std::cell::RefCell<Option<CommentRanges>> = const { std::cell::RefCell::new(None) };
}

/// Which comments' ranges have a start and which an end in the document
/// body (§17.13.4.3-4), so a start with no end anchors the comment without
/// opening a range that would never close, and a comment with no start (an
/// end alone, or only a `commentReference`) still gets an anchor.
#[derive(Clone, Debug, Default)]
pub(crate) struct CommentRanges {
    starts: std::collections::HashSet<i64>,
    ends: std::collections::HashSet<i64>,
}

impl CommentRanges {
    pub(crate) fn scan(blocks: &[ooxml_wml::types::BlockContent]) -> Self {
        let mut out = Self::default();
        for p in content_walk::all_paragraphs(blocks) {
            content_walk::walk(&p.paragraph_content, Default::default(), &mut |visit, _| match visit {
                Visit::CommentRangeStart(id) => {
                    out.starts.insert(id);
                }
                Visit::CommentRangeEnd(id) => {
                    out.ends.insert(id);
                }
                _ => {}
            });
        }
        out
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.starts.extend(other.starts);
        self.ends.extend(other.ends);
    }

    /// Make `self` the ranges the layout anchors comments by.
    pub(crate) fn publish(&self) {
        COMMENT_RANGES.with(|r| *r.borrow_mut() = Some(self.clone()));
    }
}

/// Whether comment `id`'s range has a start / an end. Unpublished (a lone
/// paragraph laid out outside a document) every range is taken as whole.
fn comment_range_has(id: i64, end: bool) -> bool {
    COMMENT_RANGES.with(|r| match &*r.borrow() {
        Some(ranges) => if end { ranges.ends.contains(&id) } else { ranges.starts.contains(&id) },
        None => true,
    })
}

/// Stable redline color for an author name (Word assigns per-author colors;
/// we use a small fixed palette keyed by a hash of the author string).
pub(crate) fn author_color(author: &str) -> &'static str {
    const PALETTE: &[&str] = &[
        "#C00000", // red
        "#0070C0", // blue
        "#00B050", // green
        "#7030A0", // purple
        "#E36C09", // orange
        "#1F9CA8", // teal
    ];
    // A name is a few words, and there is one for each change.
    let h = author.bytes().take(255).fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[h % PALETTE.len()]
}

/// One frame of the complex-field state machine (§17.16.18).
#[derive(Default)]
struct FieldFrame<'a> {
    /// Accumulated instruction text (from `instrText` runs before `separate`).
    instr: String,
    /// The form field properties its begin mark carries (`w:ffData`,
    /// §17.16.17).
    form: Option<&'a ooxml_wml::types::CTFFData>,
    /// True once the `fldChar(separate)` marker has been seen.
    in_result: bool,
    /// Whether a field around it was in its instruction where it began.
    in_code: bool,
    /// What it shows in place of its stored result, set when the
    /// instruction ends; `None` for a field whose stored result stays.
    shown: Option<Shown>,
    /// The field's link (HYPERLINK, or `\h` on a reference), stamped on its
    /// result runs.
    link: Option<Rc<str>>,
    /// True once the live value has been emitted for one result run.
    emitted: bool,
    /// `w:fldLock` on the begin mark (§17.16.18): the stored result stays.
    /// Read for a running head, where Word was measured to keep it; a lock
    /// on a page or document field is not read (not measured).
    locked: bool,
    /// The running head the field shows on this page (STYLEREF,
    /// §17.16.5.59), when it is one and the page is known.
    running_head: Option<String>,
    /// Where the field's stored result begins in the emit queue.
    result_start: usize,
}

/// What a field shows in place of its stored result.
enum Shown {
    /// A page-dependent number.
    Page(FieldCode),
    /// Text known once the document is read: a date or time, a drop-down's
    /// entry.
    Text(String),
    /// A check box (FORMCHECKBOX).
    CheckBox(field::CheckBox),
}

impl FieldFrame<'_> {
    /// Whether what comes next is its result, and that of each field around it.
    fn is_in_result(&self) -> bool {
        self.in_result && !self.in_code
    }

    /// Read the finished instruction: what it shows, its running head
    /// unless locked, and its link.
    fn resolve(&mut self, dates: &field::DocDates, ctx: &StyleContext) {
        self.shown = match resolve_field_code(&self.instr) {
            Some(code) => Some(Shown::Page(code)),
            None => field::resolve_doc_field(&self.instr, dates)
                .or_else(|| field::drop_down_entry(&self.instr, self.form))
                .map(Shown::Text)
                .or_else(|| field::check_box(&self.instr, self.form).map(Shown::CheckBox)),
        };
        if !self.locked {
            self.running_head = crate::wml::running_head::field_text(&self.instr, ctx);
        }
        self.link = field::link_target(&self.instr).and_then(link_of_field);
    }

    /// `entry`, a result run or the end mark, showing what the field shows
    /// in its place, in its formatting, if the field shows anything: a page
    /// field's value under `with_page_fields`, else a placeholder its page
    /// substitutes later; a document field's text; a check box.
    fn show<'r>(&self, entry: RunEntry<'r>) -> Option<RunEntry<'r>> {
        Some(match self.shown.as_ref()? {
            Shown::Page(code) => RunEntry {
                field: Some(*code),
                text_override: Some(page_field_text(*code).unwrap_or_else(|| "1".to_string())),
                ..entry
            },
            Shown::Text(text) => RunEntry { text_override: Some(text.clone()), ..entry },
            Shown::CheckBox(check_box) => RunEntry { check_box: Some(*check_box), text_override: Some(String::new()), ..entry },
        })
    }
}

fn link_of_field(link: field::FieldLink) -> Option<Rc<str>> {
    match link {
        field::FieldLink::Url(u) => link_target("url", &u),
        field::FieldLink::Anchor(a) => link_target("anchor", &a),
    }
}

/// The target of the hyperlink or field that the last run stood in, which its
/// next runs share.
#[derive(Default)]
struct LastLink(Option<(*const (), Option<Rc<str>>)>);

impl LastLink {
    /// The target of `element`, read by `read` for its first run.
    fn get<T>(&mut self, element: &T, read: impl FnOnce() -> Option<Rc<str>>) -> Option<Rc<str>> {
        let at = std::ptr::from_ref(element).cast();
        match &self.0 {
            Some((last, link)) if *last == at => link.clone(),
            _ => {
                let link = read();
                self.0 = Some((at, link.clone()));
                link
            }
        }
    }
}

/// A stretch of a run's text that draws in a face other than the run's own.
struct FaceSpan {
    range: std::ops::Range<usize>,
    family: String,
    /// Size the line box with the run's base face, not `family`: true for the
    /// substitute faces re-encoded symbol characters draw in (see
    /// `wml::symbol_font`), false for a font the document named.
    base_metrics: bool,
}

/// A run's text as the line breaker lays it out — the parser's `Run::text()`
/// (text, tab, carriage return, text-wrapping break) plus the characters that
/// method drops: `w:sym` (§17.3.3.30), `w:noBreakHyphen` (§17.3.3.18) and, for
/// a deleted run, `w:delText` (§17.3.3.7).
///
/// Text in a symbol font, and every `w:sym`, is re-encoded to the Unicode
/// character the font draws; `faces` records the stretches that then draw in
/// another face. `w:softHyphen` (§17.3.3.29) is still dropped: an optional
/// hyphen needs a hyphen drawn at the line end it breaks, which the packers do
/// not yet do.
struct RunText {
    text: String,
    faces: Vec<FaceSpan>,
    /// Offsets of the break opportunities UAX #14 would report but the document
    /// forbids, in order — each follows a non-breaking hyphen, which draws as U+002D
    /// "without that hyphen being a line breaking position" (§17.3.3.18). Only
    /// within the run: one that ends it is a plain hyphen to
    /// [`hold_words`].
    no_break: Vec<usize>,
    /// Absolute position tabs: the byte of the `\t` each stands as, and its
    /// target and leader (§17.3.3.23).
    ptabs: Vec<(usize, AbsoluteTab, TabLeader)>,
}

impl RunText {
    /// A field result or other replacement text: plain, in the run's face.
    fn plain(text: &str, caps: bool) -> Self {
        let text = if caps { text.to_uppercase() } else { text.to_owned() };
        RunText { text, faces: Vec::new(), no_break: Vec::new(), ptabs: Vec::new() }
    }

    /// Whether `of` would produce any text — the cheap test run before the
    /// style chain is resolved.
    fn any_in(run: &ooxml_wml::types::Run, deleted: bool) -> bool {
        run.run_content.iter().any(|rc| match rc {
            RunContent::T(t) => t.text.as_ref().is_some_and(|s| !s.is_empty()),
            RunContent::DelText(t) => deleted && t.text.as_ref().is_some_and(|s| !s.is_empty()),
            RunContent::Br(_) | RunContent::Tab(_) | RunContent::Ptab(_) | RunContent::Cr(_) | RunContent::NoBreakHyphen(_) => true,
            RunContent::Sym(sym) => sym_code(sym).is_some(),
            _ => false,
        })
    }

    /// `run`'s text. `symbol_font` is the run's own symbol font, when its text
    /// must be re-encoded; `caps` upper-cases its text (§17.3.2.5, §17.3.2.33)
    /// before re-encoding, the transform applying to the characters the run
    /// holds, and never to a `w:sym`, which names one exact character.
    fn of(
        run: &ooxml_wml::types::Run,
        deleted: bool,
        symbol_font: Option<SymbolFont>,
        caps: bool,
        font_cache: &FontCache,
    ) -> Self {
        use ooxml_wml::types::STBrType;
        let mut out = RunText { text: String::new(), faces: Vec::new(), no_break: Vec::new(), ptabs: Vec::new() };
        let push_text = |out: &mut RunText, s: &str| {
            let chars: Box<dyn Iterator<Item = char>> =
                if caps { Box::new(s.chars().flat_map(char::to_uppercase)) } else { Box::new(s.chars()) };
            for c in chars {
                match symbol_font.and_then(|f| f.map(c)) {
                    Some((u, face)) => out.push(u, face.family().map(|f| (f, true))),
                    None => out.push(c, None),
                }
            }
        };
        for rc in &run.run_content {
            match rc {
                RunContent::T(t) => push_text(&mut out, t.text.as_deref().unwrap_or("")),
                RunContent::DelText(t) if deleted => push_text(&mut out, t.text.as_deref().unwrap_or("")),
                RunContent::Tab(_) => out.push('\t', None),
                RunContent::Ptab(ptab) => {
                    let (tab, leader) = AbsoluteTab::of(ptab);
                    out.ptabs.push((out.text.len(), tab, leader));
                    out.push('\t', None);
                }
                RunContent::Cr(_) => out.push('\n', None),
                // FLOOR: `w:clear` is not read, so text after a clearing
                // break keeps wrapping beside a float.
                RunContent::Br(br) => out.push(match br.r#type {
                    Some(STBrType::Page) => PAGE_BREAK_CHAR,
                    Some(STBrType::Column) => COLUMN_BREAK_CHAR,
                    _ => '\n',
                }, None),
                RunContent::NoBreakHyphen(_) => {
                    out.push('-', None);
                    out.no_break.push(out.text.len());
                }
                RunContent::Sym(sym) => out.push_sym(sym, font_cache),
                _ => {}
            }
        }
        out
    }

    fn push(&mut self, c: char, face: Option<(&str, bool)>) {
        let start = self.text.len();
        self.text.push(c);
        let Some((family, base_metrics)) = face else { return };
        match self.faces.last_mut() {
            Some(span) if span.range.end == start && span.family == family => span.range.end = self.text.len(),
            _ => self.faces.push(FaceSpan { range: start..self.text.len(), family: family.to_owned(), base_metrics }),
        }
    }

    /// A `w:sym`: the character `@char` in the font `@font`, not the run's
    /// fonts (§17.3.3.30). `@char` is the character itself or, for a font
    /// that is not Unicode-encoded, its code shifted into U+F000–U+F0FF.
    fn push_sym(&mut self, sym: &ooxml_wml::types::CTSym, font_cache: &FontCache) {
        let Some(code) = sym_code(sym) else { return };
        let font = sym.font.as_deref().unwrap_or("");
        if let Some(symbol_font) = SymbolFont::from_family(font) {
            if let Some((u, face)) = char::from_u32(code).and_then(|c| symbol_font.map(c)) {
                return self.push(u, face.family().map(|f| (f, true)));
            }
        }
        let shifted = if (0xF000..=0xF0FF).contains(&code) && SymbolFont::from_family(font).is_none() {
            code - 0xF000
        } else {
            code
        };
        let Some(c) = char::from_u32(shifted) else { return };
        match crate::engine::fonts::try_resolve_font(font, font_cache) {
            Some(family) => self.push(c, Some((&family, false))),
            None => self.push(c, None),
        }
    }

    /// The span drawing the character at byte `at`, if any.
    fn face_at(&self, at: usize) -> Option<&FaceSpan> {
        let next = self.faces.partition_point(|f| f.range.end <= at);
        self.faces.get(next).filter(|f| f.range.contains(&at))
    }

    /// The break opportunities in `chunk`, which starts at byte `base` of the
    /// text, as (offset in `chunk`, mandatory): UAX #14's, less the ones a
    /// non-breaking hyphen forbids, plus every edge of a face span — an item
    /// carries one face. [`hold_words`] settles which of those a line can end
    /// at.
    fn breaks(&self, chunk: &str, base: usize) -> Vec<(usize, bool)> {
        let end = base + chunk.len();
        let mut out: Vec<(usize, bool)> = unicode_linebreak::linebreaks(chunk)
            .map(|(i, b)| (i, matches!(b, unicode_linebreak::BreakOpportunity::Mandatory)))
            .filter(|(i, _)| *i == chunk.len() || self.no_break.binary_search(&(base + i)).is_err())
            .collect();
        let first = self.faces.partition_point(|span| span.range.end <= base);
        let spans = self.faces[first..].iter().take_while(|span| span.range.start < end);
        out.extend(spans.flat_map(|span| [span.range.start, span.range.end])
            .filter(|edge| *edge > base && *edge < end)
            .map(|edge| (edge - base, false)));
        // Of two at one place, the one that has to end the line.
        out.sort_unstable_by_key(|(i, mandatory)| (*i, !mandatory));
        out.dedup_by_key(|(i, _)| *i);
        out
    }
}

/// The substitute faces `run`'s symbol text draws in — for the font plan,
/// which fetches them before layout. The same re-encoding `collect_items`
/// lays out with, read without the run's caps (a caps run in a dingbat font
/// may need a face this misses; it then draws through the browser's fallback).
pub(crate) fn symbol_face_families(
    run: &ooxml_wml::types::Run,
    symbol_font: Option<SymbolFont>,
    font_cache: &FontCache,
) -> impl Iterator<Item = String> {
    RunText::of(run, false, symbol_font, false, font_cache)
        .faces
        .into_iter()
        .filter(|f| f.base_metrics)
        .map(|f| f.family)
}

/// A `w:sym`'s character code: `@char`'s hex digits, big-endian.
fn sym_code(sym: &ooxml_wml::types::CTSym) -> Option<u32> {
    let bytes = sym.char.as_deref().filter(|b| !b.is_empty() && b.len() <= 3)?;
    Some(bytes.iter().fold(0u32, |acc, b| acc << 8 | u32::from(*b)))
}

/// Whether `run`'s character style (`w:rStyle`) is the Hyperlink style: by id,
/// or by its built-in name when the id is localized (`Hiperhivatkozs`).
fn names_hyperlink_style(run: &ooxml_wml::types::Run, ctx: &StyleContext) -> bool {
    let Some(id) = run.r_pr.as_ref().and_then(|rpr| rpr.run_style.as_ref()).map(|s| s.value.as_str()) else {
        return false;
    };
    id == "Hyperlink"
        || ctx
            .style(id)
            .and_then(|st| st.name.as_ref())
            .is_some_and(|n| n.value.eq_ignore_ascii_case("hyperlink"))
}

/// Whether `run` names the character style `style_id` (`w:rStyle`) and the
/// document defines no style by that id.
fn names_undefined_style(run: &ooxml_wml::types::Run, ctx: &StyleContext, style_id: &str) -> bool {
    run.r_pr
        .as_ref()
        .and_then(|rpr| rpr.run_style.as_ref())
        .is_some_and(|s| s.value == style_id && ctx.style(style_id).is_none())
}

/// A hyperlink's target (§17.16.22): its external URL, through the
/// relationship `r:id` names, or its internal bookmark `w:anchor`.
fn hyperlink_target(h: &ooxml_wml::types::Hyperlink) -> Option<Rc<str>> {
    match h.id {
        Some(ref rid) => HYPERLINK_RELS.with(|m| m.borrow().get(rid).cloned()),
        None => h.anchor.as_ref().and_then(|a| link_target("anchor", a)),
    }
}

/// Measure an item's text as `collect_items` does, so a field whose
/// result changed (PAGE/NUMPAGES) gets a correct width — not the stale width of
/// its cached one-digit result. The features `style` sets the text with are
/// settled from it (`GlyphFeatures::for_text`), so it is drawn as it is
/// measured. `faces` is the caller's shaping scope; a caller with only one item
/// to measure passes a fresh `FaceCache`.
pub(crate) fn measure_item_text<'f>(
    text: &str,
    style: &mut Rc<RunStyle>,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) -> (f64, f64, Option<ShapedRun>) {
    let font = font_cache.resolve(
        &style.family,
        if style.bold { 700 } else { 400 },
        style.italic,
    );
    measure_text_in(font, text, style, faces)
}

/// The width of `text` set as `style` says in `font`, the face its family
/// resolves to, that width without its trailing blank, and its glyphs, or the
/// widths estimated and none where the face lacks a character.
fn measure_text_in<'f>(
    font: Option<&'f LoadedFont>,
    text: &str,
    style: &mut Rc<RunStyle>,
    faces: &FaceCache<'f>,
) -> (f64, f64, Option<ShapedRun>) {
    let glyph_features = style.glyph_features.for_text(text);
    if style.glyph_features != glyph_features {
        Rc::make_mut(style).glyph_features = glyph_features;
    }
    if text.is_empty() {
        return (0.0, 0.0, None);
    }
    if let Some(mut run) = font.and_then(|f| faces.shape_with(text, f, style.font_pt, style.glyph_features)) {
        if style.char_spacing_px.abs() > 0.001 {
            let n = run.glyphs.len();
            for g in &mut run.glyphs {
                g.x_advance += style.char_spacing_px;
            }
            run.total_advance += style.char_spacing_px * n as f64;
            run.is_simple = false;
        }
        let cw = run.total_advance - run.trailing_ws_advance();
        (run.total_advance, cw, Some(run))
    } else {
        let cc = text.chars().count() as f64;
        let est = cc * pt_to_px(style.font_pt) * 0.5 + cc * style.char_spacing_px;
        (est, est, None)
    }
}

/// Change the style of an item, and share the new one among the items that shared
/// it: `last` is the style changed before, as it was and as it is.
pub(crate) fn change_style(
    style: &mut Rc<RunStyle>,
    last: &mut Option<[Rc<RunStyle>; 2]>,
    change: impl FnOnce(&mut RunStyle),
) {
    if let Some([was, is]) = last {
        if Rc::ptr_eq(was, style) {
            *style = is.clone();
            return;
        }
    }
    let was = style.clone();
    change(Rc::make_mut(style));
    *last = Some([was, style.clone()]);
}

/// Resolve a field instruction string to a renderer-substituted live field
/// code, or None for fields whose cached result we render as-is.
/// (Other fields go to `field::resolve_doc_field` at collect time.)
fn resolve_field_code(instr: &str) -> Option<FieldCode> {
    use field::{FieldInstruction as F, NumberFormat};
    let code = match field::parse(instr) {
        F::Page(sw) => FieldCode::Page(NumberFormat::from_switches(&sw)),
        F::NumPages(sw) => FieldCode::NumPages(NumberFormat::from_switches(&sw)),
        F::Section(sw) => FieldCode::Section(NumberFormat::from_switches(&sw)),
        F::SectionPages(sw) => FieldCode::SectionPages(NumberFormat::from_switches(&sw)),
        _ => return None,
    };
    Some(code)
}

#[derive(Clone)]
pub(crate) struct ImageItem {
    pub(crate) rel_id: String,
    /// The picture's frame in CSS pixels (from `<wp:extent cx cy>`), i.e. the
    /// size the bitmap is drawn at before it turns.
    pub(crate) width_px: f64,
    pub(crate) height_px: f64,
    /// What it takes in the line beyond its frame.
    pub(crate) room: Room,
    pub(crate) style: Option<Box<PictureStyle>>,
    /// The picture is a list's picture bullet (§17.9.9): it draws as any
    /// picture in the line, but it is the paragraph's numbering, as a bullet
    /// character is, not a picture of the document, so nothing selects,
    /// outlines or tints it as one.
    pub(crate) list_marker: bool,
}

impl Item {
    /// What it counts for in its paragraph's text: its bytes, or one where it
    /// has none. The pieces an item is split into count for as much together
    /// (`apply_east_asian_refinements`).
    pub(crate) fn span(&self) -> usize {
        self.text.len().max(1)
    }

    /// Its text up to the line break that may end it (§17.3.3.1), which no
    /// glyph draws and nothing measures.
    fn text_before_break(&self) -> &str {
        self.text.trim_end_matches(is_layout_control)
    }

    /// The bytes of its text where [`split`](Self::split) can cut the item, in
    /// order: where its glyph clusters start, so a line break that ends it
    /// stays with the character before it. An item is cut only when it is
    /// paragraph text that measured itself, no field whose text was rewritten
    /// and no tab.
    pub(crate) fn split_points(&self) -> Vec<usize> {
        let plain = self.char_start != CHAR_START_SENTINEL
            && self.char_len as usize == self.text.len()
            && self.field.is_none()
            && self.tab.is_none()
            && !self.is_inline_object();
        let text = self.text_before_break();
        match &self.shaped {
            Some(run) if plain && run.text == text => run.cluster_starts(),
            None if plain => text.char_indices().map(|(at, _)| at).collect(),
            _ => Vec::new(),
        }
    }

    /// The item cut into the pieces that start at its text's start and at each
    /// of `cuts`, some of its [`split_points`](Self::split_points) in order.
    /// Each has the item's style, link and marks, its own part of the byte
    /// span, the explicit codes in force where it starts, and its own glyphs,
    /// and the last takes what the others' glyphs leave of the width, so
    /// together they fill the item's room. An item with no glyphs is shared by
    /// characters, as it was estimated.
    pub(crate) fn split(mut self, cuts: &[usize]) -> Vec<Item> {
        let per_character = self.width / self.text_before_break().chars().count() as f64;
        let text = std::mem::take(&mut self.text);
        let runs = match self.shaped.take() {
            Some(run) => run.split(cuts).into_iter().map(Some).collect(),
            None => vec![None; cuts.len() + 1],
        };
        let join = self.join.take();
        let mut pieces: Vec<Item> = parts_between(cuts, text.len())
            .zip(runs)
            .map(|(part, shaped)| {
                let text = text[part.clone()].to_owned();
                let (width, blank) = shaped.as_ref().map_or_else(
                    || (per_character * text.chars().count() as f64, 0.0),
                    |run| (run.total_advance, run.trailing_ws_advance()),
                );
                let explicit = self.explicit;
                self.explicit = explicit.after(&text);
                Item {
                    text,
                    width,
                    content_width: width - blank,
                    break_after: BreakAfter::Allowed,
                    shaped,
                    bookmark: self.bookmark.take(),
                    explicit,
                    char_start: self.char_start + part.start as u32,
                    char_len: part.len() as u32,
                    join: join
                        .as_ref()
                        .and_then(|join| join.within(&part))
                        .map(Box::new),
                    ..self.clone()
                }
            })
            .collect();
        if let Some((last, others)) = pieces.split_last_mut() {
            let taken: f64 = others.iter().map(|it| it.width).sum();
            last.width = self.width - taken;
            last.content_width = (self.content_width - taken).max(0.0);
            last.break_after = self.break_after;
        }
        pieces
    }

    /// The item of a drawing set in a line, in a run styled `style`: as wide
    /// as a frame `size` px big and its `room`. The caller adds the picture or
    /// the text box it holds. It is no paragraph text, so its `char_start` is
    /// the sentinel.
    fn drawing(style: &Rc<RunStyle>, size: (f64, f64), room: Room) -> Self {
        let (_, _, width, _) = room.around((0.0, 0.0, size.0, size.1));
        Item { style: style.clone(), width, content_width: width, ..Default::default() }
    }

    /// The item of a check box in a run styled `style`: a character of its
    /// size, which is the run's unless the box names its own, shown in that
    /// point size (§17.16.29). It is no paragraph text, so its `char_start`
    /// is the sentinel.
    ///
    /// Declared, not measured in Word: it is as wide as its em.
    fn check_box(style: &Rc<RunStyle>, check_box: field::CheckBox) -> Self {
        let mut style = style.clone();
        if let Some(size_pt) = check_box.size_pt {
            Rc::make_mut(&mut style).font_pt = size_pt;
        }
        let em = pt_to_px(style.font_pt);
        let mark = DrawnMark::CheckBox { checked: check_box.checked };
        Item { style, width: em, content_width: em, drawn_mark: Some(mark), ..Default::default() }
    }

    /// The item of the rule a separator note draws in a run styled `style`,
    /// as wide as nothing until it is laid in a line
    /// ([`fit_rule`](Self::fit_rule)).
    fn note_rule(style: &Rc<RunStyle>, whole_line: bool) -> Self {
        Item { style: style.clone(), drawn_mark: Some(DrawnMark::NoteRule { whole_line }), ..Default::default() }
    }

    /// The note the item refers to.
    pub(crate) fn note(&self) -> Option<NoteRef> {
        let foot = self.footnote_id.map(|id| (NoteKind::Foot, id));
        foot.or(self.endnote_id.map(|id| (NoteKind::End, id)))
    }

    fn set_note(&mut self, (kind, id): NoteRef) {
        match kind {
            NoteKind::Foot => self.footnote_id = Some(id),
            NoteKind::End => self.endnote_id = Some(id),
        }
    }

    /// The item of a part of an equation that no line ends in, or of a line of it,
    /// with a break after it or not as `break_after` says. It is no paragraph
    /// text, so its `text` is empty and its `char_start` the sentinel. Its line is
    /// one of text in the size of its letters.
    pub(crate) fn equation(math: MathBox, break_after: BreakAfter) -> Self {
        Item {
            style: Rc::new(RunStyle { font_pt: math.letters, ..Default::default() }),
            width: math.width + math.gap(),
            content_width: math.width_at_end(),
            break_after,
            math: Some(Box::new(math)),
            ..Default::default()
        }
    }

    /// How a line that starts with the item is set, if it is a display equation.
    pub(crate) fn display(&self) -> Option<Display> {
        self.math.as_ref()?.display
    }

    /// The item of a text box, shape or group set in a line, taking `room`
    /// there, its content not laid out yet.
    fn text_box(style: &Rc<RunStyle>, etb: ExtractedTextBox, room: Room) -> Self {
        let (width_px, height_px) = etb.size;
        let content = TextBoxContent {
            raw: etb.content,
            lines: Vec::new(),
            rows: Vec::new(),
            floats: StoryFloats::default(),
            width_px,
            height_px,
            room,
            frame: etb.frame,
            rule: None,
        };
        Item { text_box: Some(Box::new(content)), ..Item::drawing(style, etb.size, room) }
    }

    /// The item of the horizontal rule `rule` in a run styled `style`, `etb`
    /// its paint and its height: as wide as nothing until it is laid in a
    /// line ([`fit_rule`](Self::fit_rule)).
    fn rule(style: &Rc<RunStyle>, etb: ExtractedTextBox, rule: VmlRule) -> Self {
        let mut item = Item::text_box(style, etb, Room::default());
        if let Some(content) = item.text_box.as_mut() {
            content.rule = Some(rule);
        }
        item
    }

    /// Lay a horizontal rule in a line `width` px wide: the item takes all of
    /// it, so the rule stands on a line of its own; the rule takes its share
    /// of it, and stands where its alignment puts it in the rest. The rule of a
    /// separator note takes all of the line or 2 inches of it, as Word draws
    /// one. Any other item is left as it is.
    pub(crate) fn fit_rule(&mut self, width: f64) {
        if let Some(DrawnMark::NoteRule { whole_line }) = self.drawn_mark {
            self.width = if whole_line { width.max(0.0) } else { pt_to_px(144.0).min(width.max(0.0)) };
            self.content_width = self.width;
        }
        let Some(content) = self.text_box.as_mut() else { return };
        let Some(rule) = content.rule else { return };
        let width = width.max(0.0);
        content.width_px = width * rule.share;
        let rest = width - content.width_px;
        content.room = Room { left: rest * rule.lead, right: rest * (1.0 - rule.lead), ..Room::default() };
        (self.width, self.content_width) = (width, width);
    }

    /// Hold a tab within `room` px, or within the least width of one where
    /// there is less.
    pub(crate) fn keep_tab_within(&mut self, room: f64) {
        if self.width > room {
            self.width = room.max(pt_to_px(3.0));
            self.content_width = self.width;
        }
    }

    /// Whether the item is a horizontal rule, as wide as the line it is laid
    /// in ([`fit_rule`](Self::fit_rule)).
    pub(crate) fn is_rule(&self) -> bool {
        self.text_box.as_ref().is_some_and(|t| t.rule.is_some())
    }

    /// The picture, text box, shape or group set here: its frame's size, the
    /// room it takes beyond that, and how it turns on its frame.
    fn inline_drawing(&self) -> Option<((f64, f64), Room, Transform)> {
        let picture = self.image.as_ref().map(|i| ((i.width_px, i.height_px), i.room, Transform::of_style(i.style.as_deref())));
        picture.or_else(|| self.text_box.as_ref().map(|t| ((t.width_px, t.height_px), t.room, t.frame.transform)))
    }

    /// Take the room of the drawing set here in a line that is turned by a quarter,
    /// `to_right` or to the left, while the drawing stays upright. A horizontal rule
    /// turns with its line.
    pub(crate) fn keep_upright(&mut self, to_right: bool) {
        if self.is_rule() {
            return;
        }
        let room = self.image.as_mut().map(|i| (i.width_px, i.height_px, &mut i.room));
        let room = room.or_else(|| self.text_box.as_mut().map(|t| (t.width_px, t.height_px, &mut t.room)));
        let Some((w, h, room)) = room else { return };
        let page = Insets { left: room.left, top: room.top, right: room.right, bottom: room.bottom };
        let Insets { left, top, right, bottom } = if to_right { page.turned_right() } else { page.turned_left() };
        // The frame keeps its size and its middle, and is as wide as it was high.
        let wider = (h - w) / 2.0;
        *room = Room { left: left + wider, top: top - wider, right: right + wider, bottom: bottom - wider };
        self.width = room.around((0.0, 0.0, w, h)).2;
        self.content_width = self.width;
    }

    /// Where the drawing set here draws, the item's left edge at `x_left` on a
    /// line whose baseline is at `baseline_y`: its frame, and how it turns on
    /// it. The one place that puts an inline drawing on the page, for the
    /// paint and for what marks it there.
    ///
    /// Its room starts at the item's left edge and stands on the baseline.
    /// Declared, not measured in Word: so the frame stands right of its left
    /// effect and above its bottom one.
    pub(crate) fn drawn_at(&self, x_left: f64, baseline_y: f64) -> Option<(Xywh, Transform)> {
        let ((w, h), room, turn) = self.inline_drawing()?;
        Some(((x_left + room.left, baseline_y - room.bottom - h, w, h), turn))
    }

    /// Whether it keeps the spaces after its text on its left, its visual end,
    /// which is where its width counts them: a word stored right to left, and
    /// a run of neutrals the bidi pass stores that way. A lone glyph has no
    /// order and keeps its spaces on the right, as the canvas does.
    pub(crate) fn spaces_on_left(&self) -> bool {
        self.rtl && self.shaped.as_ref().is_none_or(|run| run.rtl)
    }

    /// Take the room of the spaces after its text away.
    fn close_blank(&mut self) {
        self.width = self.content_width;
        if let Some(run) = &mut self.shaped {
            let end = run.text.trim_end().len() as u32;
            for g in run.glyphs.iter_mut().filter(|g| g.cluster >= end) {
                g.x_advance = 0.0;
            }
            run.total_advance = run.glyphs.iter().map(|g| g.x_advance).sum();
        }
    }

    pub(crate) fn visible_text(&self) -> String {
        self.text.chars().filter(|c| !is_layout_control(*c)).collect()
    }

    /// The characters the canvas draws for the item: its visible text, with
    /// the tatweels that lengthen it.
    pub(crate) fn drawn_text(&self) -> String {
        let text = self.visible_text();
        match &self.join {
            Some(join) => join.draw(text),
            None => text,
        }
    }

    /// Whether the page the item lands on can give it another text
    /// (`render::substitute_page_text`): a page-dependent field's value, or a
    /// note's mark.
    pub(crate) fn text_depends_on_page(&self) -> bool {
        self.field.is_some() || self.footnote_id.is_some() || self.endnote_id.is_some()
    }

    /// Whether the item puts nothing on the page but blank space: its text
    /// is all whitespace (a space, a tab) and it is no inline object. A
    /// picture, a text box or shape, an equation and a check box carry no
    /// text of their own, and are content.
    pub(crate) fn is_only_whitespace(&self) -> bool {
        !self.is_inline_object() && self.text.chars().all(char::is_whitespace)
    }

    /// A picture, a text box or shape, an equation or a check box set in the
    /// line.
    fn is_inline_object(&self) -> bool {
        self.inline_drawing().is_some() || self.math.is_some() || self.drawn_mark.is_some()
    }

    /// Whether no word runs through the item: a tab, an inline object, or a
    /// list number.
    fn stands_alone(&self) -> bool {
        self.tab.is_some() || self.is_inline_object() || self.list_number.is_some()
    }
}

pub(crate) struct LayoutLine {
    pub(crate) items: Vec<Item>,
    width: f64,
    pub(crate) max_ascent: f64,
    pub(crate) max_descent: f64,
    pub(crate) max_font_pt: f64,
    /// How much taller than its text the drawings set in it make the line
    /// ([`fit_drawings`]): the part that Auto line spacing does not scale.
    pub(crate) drawing_extra: f64,
    /// The break that ends the line: `PageBreak` closes the page after it,
    /// `ColumnBreak` the column; `Allowed` when the line simply filled.
    pub(crate) ends_with: BreakAfter,
    /// The blank item the wrap after this line dropped, if one was there: it
    /// takes no room and is not drawn, but stands between the words again
    /// when the lines are broken at another width ([`LayoutLine::unbroken`]).
    pub(crate) dropped_space: Option<Box<Item>>,
    /// What sets the line as one of a display equation: its first one's.
    display: Option<Display>,
    /// How many more items the line holds than it was broken into: the bidi
    /// pass splits an item whose characters take two levels
    /// (`bidi_reorder_line`).
    splits: usize,
}

impl LayoutLine {
    pub(crate) fn new() -> Self {
        Self {
            items: Vec::new(),
            width: 0.0,
            max_ascent: 0.0,
            max_descent: 0.0,
            max_font_pt: DEFAULT_FONT_PT,
            drawing_extra: 0.0,
            ends_with: BreakAfter::Allowed,
            dropped_space: None,
            display: None,
            splits: 0,
        }
    }
    /// A line whose text `set` holds, as tall as that.
    pub(crate) fn of(set: &WrappedLine) -> Self {
        Self {
            max_ascent: set.max_ascent,
            max_descent: set.max_descent,
            max_font_pt: set.max_font_pt,
            drawing_extra: set.drawing_extra,
            ends_with: set.ends_with,
            ..Self::new()
        }
    }
    /// The line's items and the space its wrap dropped: what breaking the
    /// text again has to start from. `items` alone would join the last word of
    /// this line to the first of the next.
    pub(crate) fn unbroken(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().chain(self.dropped_space.as_deref())
    }
    /// How many of the paragraph's items, in logical order, the line took:
    /// where breaking the rest of the paragraph starts.
    pub(crate) fn consumed(&self) -> usize {
        self.unbroken().count() - self.splits
    }
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    fn push(&mut self, item: Item, font_cache: &FontCache) {
        self.width += item.width;
        self.display = self.display.or(item.display());
        accumulate_item_metrics(&item, &mut self.max_ascent, &mut self.max_descent, &mut self.max_font_pt, font_cache);
        self.items.push(item);
    }
    pub(crate) fn width(&self) -> f64 {
        self.width
    }
}

#[cfg(test)]
mod decimal_tab_tests {
    use super::*;
    use crate::engine::paint::RunStyle;

    /// A text item with no shaped run, so `decimal_pre_separator_width` takes the
    /// estimate path (proportional split by char count). `width` stands in for
    /// the item's measured advance; chars are assumed uniform here for the test.
    fn item(text: &str, width: f64) -> Item {
        Item {
            text: text.to_string(),
            style: RunStyle::marker(),
            width,
            content_width: width,
            char_start: 0,
            char_len: text.len() as u32,
            ..Default::default()
        }
    }

    #[test]
    fn separator_in_single_item_splits_at_dot() {
        // "3.14": 4 chars, width 40 → 1 char before '.' → 10px pre-separator.
        let pre = decimal_pre_separator_width(&[item("3.14", 40.0)]);
        assert!((pre - 10.0).abs() < 1e-9, "pre={pre}");
    }

    #[test]
    fn longer_integer_part_widens_pre_separator() {
        // "100.5": 5 chars, width 50 → 3 chars before '.' → 30px.
        let pre = decimal_pre_separator_width(&[item("100.5", 50.0)]);
        assert!((pre - 30.0).abs() < 1e-9, "pre={pre}");
    }

    #[test]
    fn no_separator_returns_full_span_width() {
        // "42" has no '.'/',' → whole span width (right-align fallback).
        let pre = decimal_pre_separator_width(&[item("42", 20.0)]);
        assert!((pre - 20.0).abs() < 1e-9, "pre={pre}");
    }

    #[test]
    fn comma_separator_is_recognized() {
        // Locale ',' decimal: "3,5" → 1 char before ',' of 3 → width/3.
        let pre = decimal_pre_separator_width(&[item("3,5", 30.0)]);
        assert!((pre - 10.0).abs() < 1e-9, "pre={pre}");
    }

    #[test]
    fn separator_spanning_multiple_items_sums_prior_widths() {
        // Span split across items (e.g. label + number after a break): the '.'
        // sits in the 2nd item; prior item widths are fully counted, then the
        // partial up to the dot.
        let span = [item("100", 30.0), item("0.5", 30.0)];
        // 2nd item "0.5": 3 chars, width 30 → 1 char before '.' → 10. Plus 30.
        let pre = decimal_pre_separator_width(&span);
        assert!((pre - 40.0).abs() < 1e-9, "pre={pre}");
    }

    #[test]
    fn first_separator_wins() {
        // "1.2.3" must align on the FIRST dot, not the last.
        let pre = decimal_pre_separator_width(&[item("1.2.3", 50.0)]);
        // 5 chars, width 50 → 1 char before first '.' → 10.
        assert!((pre - 10.0).abs() < 1e-9, "pre={pre}");
    }
}
