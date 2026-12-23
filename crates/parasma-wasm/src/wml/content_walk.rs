//! One walk over a paragraph's content, at any depth.
//!
//! A paragraph's runs can sit inside any nesting of wrappers: hyperlinks
//! (§17.16.22), simple fields (§17.16.19), run-level content controls
//! (§17.5.2.31), smart tags (§17.5.1.9), custom XML (§17.5.1.3), direction and
//! bidi overrides (§17.3.2.8, §17.3.2.3), and tracked insertions, deletions and
//! moves (§17.13.5). Readers that only looked at direct runs, or at one wrapper
//! kind one level deep, dropped the rest: a corpus probe found no text inside
//! smart tags at all. Layout and the load-time collectors (fonts, code points,
//! images) now all walk the content through this one function, so they agree
//! on which runs a paragraph has. [`flatten_blocks`] does the same
//! for the blocks of a body, cell, header or text box, and [`walk_drawn`]
//! for what is drawn from them, text boxes too.

use ooxml_wml::ext::{RunExt, StyleContext};
use ooxml_wml::types::{
    Bookmark, CTRunTrackChange, CTSimpleField, CTTxbxContent, Hyperlink, Paragraph, ParagraphContent, Run,
    RunContentChoice, RunProperties,
};

use crate::engine::fonts::ThemeFonts;
use crate::wml::bidi::{Explicit, Explicits};
use crate::wml::drawing::{drawing_is_hidden, extract_drawing_shape, BoxContent, ExtractedTextBox, GroupMember};

/// What a tracked change does to the runs inside it (§17.13.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Revision {
    /// `w:ins` or `w:moveTo`: text added here.
    Inserted,
    /// `w:del` or `w:moveFrom`: text removed from here.
    Deleted,
}

/// The wrappers a piece of content sits in, innermost first.
#[derive(Clone, Copy, Default)]
pub(crate) struct Context<'a> {
    pub(crate) hyperlink: Option<&'a Hyperlink>,
    pub(crate) simple_field: Option<&'a CTSimpleField>,
    /// The tracked change and its author. Nested changes keep the outer one,
    /// so text inserted inside a deletion draws as deleted.
    pub(crate) revision: Option<(Revision, &'a str)>,
    /// The `w:dir` and `w:bdo` elements around it, outermost first.
    pub(crate) explicit: Explicits,
}

impl Context<'_> {
    /// This context inside a `w:dir` or `w:bdo` element standing for `code`.
    fn within(self, code: Explicit) -> Self {
        Context {
            explicit: self.explicit.with(code),
            ..self
        }
    }
}

/// The direction a `w:dir` or `w:bdo` names; without one it is `ltr`
/// (§17.3.2.8, §17.3.2.3).
fn rtl(value: Option<ooxml_wml::types::STDirection>) -> bool {
    matches!(value, Some(ooxml_wml::types::STDirection::Rtl))
}

/// One thing the walk reports, with the context it was found in.
pub(crate) enum Visit<'a> {
    Run(&'a Run),
    BookmarkStart(&'a Bookmark),
    CommentRangeStart(i64),
    CommentRangeEnd(i64),
}

/// Walk `content` in document order, reporting each run and marker with its
/// context.
pub(crate) fn walk<'a>(
    content: &'a [ParagraphContent],
    ctx: Context<'a>,
    visit: &mut impl FnMut(Visit<'a>, Context<'a>),
) {
    for item in content {
        walk_one(item, ctx, visit);
    }
}

/// [`walk`] for one item.
pub(crate) fn walk_one<'a>(
    item: &'a ParagraphContent,
    ctx: Context<'a>,
    visit: &mut impl FnMut(Visit<'a>, Context<'a>),
) {
    use ParagraphContent as P;
    match item {
        P::R(r) => visit(Visit::Run(r), ctx),
        P::BookmarkStart(b) => visit(Visit::BookmarkStart(b), ctx),
        P::CommentRangeStart(c) => visit(Visit::CommentRangeStart(c.id), ctx),
        P::CommentRangeEnd(c) => visit(Visit::CommentRangeEnd(c.id), ctx),
        P::Hyperlink(h) => walk(&h.paragraph_content, Context { hyperlink: Some(h), ..ctx }, visit),
        P::FldSimple(f) => walk(&f.paragraph_content, Context { simple_field: Some(f), ..ctx }, visit),
        P::Sdt(s) => {
            if let Some(content) = &s.sdt_content {
                walk(&content.paragraph_content, ctx, visit);
            }
        }
        P::SmartTag(s) => walk(&s.paragraph_content, ctx, visit),
        P::CustomXml(c) => walk(&c.paragraph_content, ctx, visit),
        P::Dir(d) => walk(
            &d.paragraph_content,
            ctx.within(Explicit::embedding(rtl(d.value))),
            visit,
        ),
        P::Bdo(b) => walk(
            &b.paragraph_content,
            ctx.within(Explicit::override_of(rtl(b.value))),
            visit,
        ),
        P::Ins(c) | P::MoveTo(c) => walk_revision(c, Revision::Inserted, ctx, visit),
        P::Del(c) | P::MoveFrom(c) => walk_revision(c, Revision::Deleted, ctx, visit),
        _ => {}
    }
}

fn walk_revision<'a>(
    change: &'a CTRunTrackChange,
    kind: Revision,
    ctx: Context<'a>,
    visit: &mut impl FnMut(Visit<'a>, Context<'a>),
) {
    let ctx = Context { revision: ctx.revision.or(Some((kind, change.author.as_str()))), ..ctx };
    for item in &change.run_content {
        use RunContentChoice as C;
        match item {
            C::R(r) => visit(Visit::Run(r), ctx),
            C::BookmarkStart(b) => visit(Visit::BookmarkStart(b), ctx),
            C::CommentRangeStart(c) => visit(Visit::CommentRangeStart(c.id), ctx),
            C::CommentRangeEnd(c) => visit(Visit::CommentRangeEnd(c.id), ctx),
            C::Sdt(s) => {
                if let Some(content) = &s.sdt_content {
                    walk(&content.paragraph_content, ctx, visit);
                }
            }
            C::SmartTag(s) => walk(&s.paragraph_content, ctx, visit),
            C::CustomXml(c) => walk(&c.paragraph_content, ctx, visit),
            C::Dir(d) => walk(
                &d.paragraph_content,
                ctx.within(Explicit::embedding(rtl(d.value))),
                visit,
            ),
            C::Bdo(b) => walk(
                &b.paragraph_content,
                ctx.within(Explicit::override_of(rtl(b.value))),
                visit,
            ),
            C::Ins(c) | C::MoveTo(c) => walk_revision(c, Revision::Inserted, ctx, visit),
            C::Del(c) | C::MoveFrom(c) => walk_revision(c, Revision::Deleted, ctx, visit),
            _ => {}
        }
    }
}

// ─── Blocks ──────────────────────────────────────────────────────────────────

/// A block resolved to its renderable form, with its wrappers unwrapped.
pub(crate) enum FlatBlock<'a> {
    Para(&'a ooxml_wml::types::Paragraph),
    Table(&'a ooxml_wml::types::Table),
}

/// Flatten `blocks`, descending into block-level content controls
/// (§17.5.2.29) and custom XML (§17.5.1.6) at any depth, so their paragraphs
/// and tables are laid out. Word wraps cover pages, header page numbers and
/// built-in text-box content in a control. Other block markup (bookmarks,
/// ranges) is skipped.
pub(crate) fn flatten_blocks<'a>(blocks: &'a [ooxml_wml::types::BlockContent], out: &mut Vec<FlatBlock<'a>>) {
    use ooxml_wml::types::BlockContent as B;
    for b in blocks {
        match b {
            B::P(p) => out.push(FlatBlock::Para(p)),
            B::Tbl(t) => out.push(FlatBlock::Table(t)),
            B::Sdt(sdt) => {
                if let Some(content) = &sdt.sdt_content {
                    flatten_block_choices(&content.block_content, out);
                }
            }
            B::CustomXml(c) => flatten_block_choices(&c.block_content, out),
            _ => {}
        }
    }
}

/// The content of a block wrapper is a sibling enum (`BlockContentChoice`);
/// same flattening.
fn flatten_block_choices<'a>(
    blocks: &'a [ooxml_wml::types::BlockContentChoice],
    out: &mut Vec<FlatBlock<'a>>,
) {
    use ooxml_wml::types::BlockContentChoice as BC;
    for b in blocks {
        match b {
            BC::P(p) => out.push(FlatBlock::Para(p)),
            BC::Tbl(t) => out.push(FlatBlock::Table(t)),
            BC::Sdt(sdt) => {
                if let Some(content) = &sdt.sdt_content {
                    flatten_block_choices(&content.block_content, out);
                }
            }
            BC::CustomXml(c) => flatten_block_choices(&c.block_content, out),
            _ => {}
        }
    }
}

/// Every paragraph in `blocks`, in document order: through block wrappers and
/// into every table cell, nested tables included, so content inside a cover
/// page's content control is not missed. What a text box holds is not in it
/// ([`walk_drawn`]).
pub(crate) fn all_paragraphs(blocks: &[ooxml_wml::types::BlockContent]) -> Vec<&Paragraph> {
    fn walk_blocks<'a>(blocks: &'a [ooxml_wml::types::BlockContent], out: &mut Vec<&'a Paragraph>) {
        let mut flat = Vec::new();
        flatten_blocks(blocks, &mut flat);
        for block in flat {
            match block {
                FlatBlock::Para(p) => out.push(p),
                FlatBlock::Table(t) => {
                    for row in crate::wml::table::table_rows(t) {
                        for cell in crate::wml::table::collect_row_cells(row) {
                            walk_blocks(&cell.block_content, out);
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk_blocks(blocks, &mut out);
    out
}

/// Report every paragraph drawn for `blocks`: those of [`all_paragraphs`] in
/// the rows a table lays out, and the stories of the text boxes, shapes and
/// groups in their runs (§20.4.2.38), as deep as boxes inside boxes are
/// drawn. A box's story is read from its drawing, so it is in no other walk
/// of the document. `theme` is what reading a drawing needs. Each comes with
/// the run formatting its table's style in `styles` gives its cell (§17.7.6),
/// nearest first, as it is laid out: none outside a table, and none in a box,
/// whose story takes nothing from the table around it.
pub(crate) fn walk_drawn(
    blocks: &[ooxml_wml::types::BlockContent],
    theme: &ThemeFonts,
    styles: &StyleContext,
    visit: &mut dyn FnMut(&Paragraph, &[&RunProperties]),
) {
    fn at_depth(
        blocks: &[ooxml_wml::types::BlockContent],
        theme: &ThemeFonts,
        styles: &StyleContext,
        cell_rprs: &[&RunProperties],
        depth: usize,
        visit: &mut dyn FnMut(&Paragraph, &[&RunProperties]),
    ) {
        let mut flat = Vec::new();
        flatten_blocks(blocks, &mut flat);
        for block in &flat {
            match block {
                FlatBlock::Para(p) => {
                    visit(p, cell_rprs);
                    if depth < crate::wml::render::TEXT_BOX_DEPTH_LIMIT {
                        for story in paragraph_runs(p)
                            .into_iter()
                            .flat_map(|run| box_stories(run, theme))
                        {
                            at_depth(&story.block_content, theme, styles, &[], depth + 1, visit);
                        }
                    }
                }
                FlatBlock::Table(t) => {
                    for (cell, rprs) in crate::wml::table::styled_cells(t, styles) {
                        at_depth(&cell.block_content, theme, styles, &rprs, depth, visit);
                    }
                }
            }
        }
    }
    at_depth(blocks, theme, styles, &[], 0, visit);
}

/// The text boxes, shapes, groups and canvases `run` draws, hidden ones left
/// out: its DrawingML ones, then its legacy ones. None is fitted to its text.
pub(crate) fn drawn_boxes(run: &Run, theme: &ThemeFonts) -> Vec<ExtractedTextBox> {
    let drawn = run.drawings().into_iter().filter(|d| !drawing_is_hidden(d)).filter_map(|d| extract_drawing_shape(d, theme, None));
    let legacy = run.run_content.iter().filter_map(|rc| crate::wml::vml::legacy_drawing(rc, None)).filter_map(|(drawn, _)| match drawn {
        crate::wml::vml::Legacy::Shape(text_box) => Some(*text_box),
        crate::wml::vml::Legacy::Picture { .. } | crate::wml::vml::Legacy::Rule { .. } => None,
    });
    drawn.chain(legacy).collect()
}

/// Whether `run`, in `paragraph`, is hidden text (`w:vanish`, §17.3.2.41),
/// which draws nothing. `table_rprs` is the run formatting its cell gives it
/// ([`walk_drawn`]).
pub(crate) fn run_is_hidden(run: &Run, paragraph: &Paragraph, table_rprs: &[&RunProperties], styles: &StyleContext) -> bool {
    let char_rprs = crate::collect_char_style_rprs(run, styles);
    let para_rprs = crate::collect_paragraph_style_rprs(paragraph, styles);
    crate::resolve_run_toggle(&run.r_pr, &char_rprs, &para_rprs, table_rprs, styles, |rpr| &rpr.vanish)
}

/// The stories of the text boxes `run` draws, and those of the shapes of its
/// groups. One that runs through linked boxes is the first one's. A text path
/// is no story: WordArt's text is drawn, not walked.
fn box_stories(run: &Run, theme: &ThemeFonts) -> Vec<CTTxbxContent> {
    fn collect(content: BoxContent, out: &mut Vec<CTTxbxContent>) {
        match content {
            BoxContent::Story(story) => out.push(story),
            BoxContent::Linked(link) => out.extend(link.story()),
            BoxContent::Group(members) => {
                for member in members {
                    if let GroupMember::Shape { content: Some(content), .. } = member {
                        collect(content, out);
                    }
                }
            }
            BoxContent::TextPath { .. } => {}
        }
    }
    let mut stories = Vec::new();
    for content in drawn_boxes(run, theme).into_iter().filter_map(|text_box| text_box.content) {
        collect(content, &mut stories);
    }
    stories
}

/// Every run of `paragraph`, at any depth, in document order.
pub(crate) fn paragraph_runs(paragraph: &Paragraph) -> Vec<&Run> {
    runs_in(&paragraph.paragraph_content, Context::default()).into_iter().map(|(r, _)| r).collect()
}

/// Every run of `content`, at any depth, in document order, with the context
/// it sits in.
pub(crate) fn runs_in<'a>(content: &'a [ParagraphContent], ctx: Context<'a>) -> Vec<(&'a Run, Context<'a>)> {
    let mut runs = Vec::new();
    walk(content, ctx, &mut |v, c| {
        if let Visit::Run(r) = v {
            runs.push((r, c));
        }
    });
    runs
}

// ─── Mutable walk ────────────────────────────────────────────────────────────
//
// The writable twin of `walk` + `all_paragraphs`, for load-time rewrites (a
// header part's relationship ids). It must list the same wrappers as the
// readers above: a wrapper missing here keeps content the readers then lay
// out unrewritten.

/// What the mutable walk reports: a run, or a hyperlink (§17.16.22) before
/// the runs inside it.
pub(crate) enum ContentMut<'a> {
    Run(&'a mut Run),
    Hyperlink(&'a mut Hyperlink),
}

/// Call `f` on every run and hyperlink in `blocks`, at any depth: through
/// block wrappers, into table cells and nested tables, and through every
/// paragraph-content wrapper `walk` descends into.
pub(crate) fn for_each_content_mut(blocks: &mut [ooxml_wml::types::BlockContent], f: &mut impl FnMut(ContentMut)) {
    use ooxml_wml::types::{BlockContent as B, BlockContentChoice as BC};
    fn choices(blocks: &mut [BC], f: &mut impl FnMut(ContentMut)) {
        for b in blocks {
            match b {
                BC::P(p) => runs_mut(&mut p.paragraph_content, f),
                BC::Tbl(t) => table(t, f),
                BC::Sdt(s) => {
                    if let Some(c) = s.sdt_content.as_mut() {
                        choices(&mut c.block_content, f);
                    }
                }
                BC::CustomXml(c) => choices(&mut c.block_content, f),
                _ => {}
            }
        }
    }
    fn table(t: &mut ooxml_wml::types::Table, f: &mut impl FnMut(ContentMut)) {
        use ooxml_wml::types::{CellContent as C, RowContent as R};
        fn cells(list: &mut [C], f: &mut impl FnMut(ContentMut)) {
            for c in list {
                match c {
                    C::Tc(tc) => for_each_content_mut(&mut tc.block_content, f),
                    C::Sdt(s) => {
                        if let Some(content) = s.sdt_content.as_mut() {
                            cells(&mut content.cells, f);
                        }
                    }
                    C::CustomXml(x) => cells(&mut x.cells, f),
                    _ => {}
                }
            }
        }
        fn rows(list: &mut [R], f: &mut impl FnMut(ContentMut)) {
            for r in list {
                match r {
                    R::Tr(tr) => cells(&mut tr.cells, f),
                    R::Sdt(s) => {
                        if let Some(content) = s.sdt_content.as_mut() {
                            rows(&mut content.rows, f);
                        }
                    }
                    R::CustomXml(x) => rows(&mut x.rows, f),
                    _ => {}
                }
            }
        }
        rows(&mut t.rows, f);
    }
    for b in blocks {
        match b {
            B::P(p) => runs_mut(&mut p.paragraph_content, f),
            B::Tbl(t) => table(t, f),
            B::Sdt(s) => {
                if let Some(c) = s.sdt_content.as_mut() {
                    choices(&mut c.block_content, f);
                }
            }
            B::CustomXml(c) => choices(&mut c.block_content, f),
            _ => {}
        }
    }
}

/// [`for_each_content_mut`] for one paragraph's content.
fn runs_mut(content: &mut [ParagraphContent], f: &mut impl FnMut(ContentMut)) {
    use ParagraphContent as P;
    for item in content {
        match item {
            P::R(r) => f(ContentMut::Run(r)),
            P::Hyperlink(h) => {
                f(ContentMut::Hyperlink(h));
                runs_mut(&mut h.paragraph_content, f);
            }
            P::FldSimple(x) => runs_mut(&mut x.paragraph_content, f),
            P::Sdt(s) => {
                if let Some(c) = s.sdt_content.as_mut() {
                    runs_mut(&mut c.paragraph_content, f);
                }
            }
            P::SmartTag(x) => runs_mut(&mut x.paragraph_content, f),
            P::CustomXml(x) => runs_mut(&mut x.paragraph_content, f),
            P::Dir(x) => runs_mut(&mut x.paragraph_content, f),
            P::Bdo(x) => runs_mut(&mut x.paragraph_content, f),
            P::Ins(c) | P::MoveTo(c) | P::Del(c) | P::MoveFrom(c) => revision_runs_mut(c, f),
            _ => {}
        }
    }
}

fn revision_runs_mut(change: &mut CTRunTrackChange, f: &mut impl FnMut(ContentMut)) {
    use RunContentChoice as C;
    for item in &mut change.run_content {
        match item {
            C::R(r) => f(ContentMut::Run(r)),
            C::Sdt(s) => {
                if let Some(c) = s.sdt_content.as_mut() {
                    runs_mut(&mut c.paragraph_content, f);
                }
            }
            C::SmartTag(x) => runs_mut(&mut x.paragraph_content, f),
            C::CustomXml(x) => runs_mut(&mut x.paragraph_content, f),
            C::Dir(x) => runs_mut(&mut x.paragraph_content, f),
            C::Bdo(x) => runs_mut(&mut x.paragraph_content, f),
            C::Ins(c) | C::MoveTo(c) | C::Del(c) | C::MoveFrom(c) => revision_runs_mut(c, f),
            _ => {}
        }
    }
}
